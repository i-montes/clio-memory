use rust_stemmers::{Algorithm, Stemmer};
use std::collections::{HashMap, HashSet};

use unicode_normalization::UnicodeNormalization;

fn algorithm(lang: &str) -> Option<Algorithm> {
    match lang {
        "es" => Some(Algorithm::Spanish),
        "en" => Some(Algorithm::English),
        "fr" => Some(Algorithm::French),
        "de" => Some(Algorithm::German),
        "pt" => Some(Algorithm::Portuguese),
        "it" => Some(Algorithm::Italian),
        _ => None,
    }
}

const STOP_ES: [&str; 62] = [
    "a", "al", "algo", "como", "cómo", "con", "cual", "cuál", "cuando", "cuándo", "de", "del",
    "donde", "dónde", "e", "el", "en", "es", "esa", "ese", "eso", "esta", "este", "esto", "la",
    "las", "le", "les", "lo", "los", "me", "mi", "mis", "muy", "no", "o", "para", "pero", "por",
    "que", "qué", "quien", "quién", "se", "si", "sí", "sin", "sobre", "son", "su", "sus", "te",
    "tu", "tus", "u", "un", "una", "uno", "unos", "unas", "y", "ya",
];
const STOP_EN: [&str; 28] = [
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "how", "in", "is", "it", "of",
    "on", "or", "that", "the", "this", "to", "was", "were", "what", "where", "which", "who",
    "with",
];

fn is_stop(lang: &str, word: &str) -> bool {
    match lang {
        "es" => STOP_ES.contains(&word),
        "en" => STOP_EN.contains(&word),
        _ => false,
    }
}

/// Like `tokens` but without the function words of languages we know ("de", "en la", "the"):
/// what is left is what a query is actually about.
pub(crate) fn content_tokens(lang: &str, text: &str) -> Vec<String> {
    tokens_where(lang, text, true)
}

/// What `text` is about, as a short query: its words without the function words of the
/// languages we know, each once, at most `max` (a memory used as a query stays cheap).
pub(crate) fn about(text: &str, max: usize) -> String {
    let mut seen: Vec<String> = Vec::new();
    for w in text.split(|c: char| !c.is_alphanumeric()) {
        let lower = w.to_lowercase();
        if lower.is_empty()
            || is_stop("es", &lower)
            || is_stop("en", &lower)
            || seen.contains(&lower)
        {
            continue;
        }
        seen.push(lower);
        if seen.len() == max {
            break;
        }
    }
    seen.join(" ")
}

/// Lowercased tokens of `text`, each reduced to its stem for `lang`.
pub(crate) fn tokens(lang: &str, text: &str) -> Vec<String> {
    tokens_where(lang, text, false)
}

fn tokens_where(lang: &str, text: &str, skip_stop: bool) -> Vec<String> {
    let stemmer = algorithm(lang).map(Stemmer::create);
    let text: String = text.nfc().collect();
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .filter(|lower| !(skip_stop && is_stop(lang, lower)))
        .map(|lower| {
            stemmer
                .as_ref()
                .map_or_else(|| lower.clone(), |s| s.stem(&lower).into_owned())
        })
        .collect()
}

/// Whether texts contain enough of a query's stems, for many texts in a row: each distinct word is
/// stemmed once, and a text is read only until it has enough. The same answer as counting the
/// query's stems in the set of `tokens(lang, text)`.
pub(crate) struct Coverage<'a> {
    stemmer: Option<Stemmer>,
    wanted: &'a HashSet<String>,
    /// How many of `wanted` a text must contain.
    needed: f64,
    memo: HashMap<String, String>,
}

impl<'a> Coverage<'a> {
    pub(crate) fn new(lang: &str, wanted: &'a HashSet<String>, needed: f64) -> Self {
        Self {
            stemmer: algorithm(lang).map(Stemmer::create),
            wanted,
            needed,
            memo: HashMap::new(),
        }
    }

    pub(crate) fn covers(&mut self, text: &str) -> bool {
        if self.needed <= 0.0 {
            return true;
        }
        let mut found: HashSet<&str> = HashSet::new();
        let text: String = text.nfc().collect();
        for word in text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
        {
            let lower = word.to_lowercase();
            let stem = match self.memo.get(&lower) {
                Some(s) => s,
                None => {
                    let s = self
                        .stemmer
                        .as_ref()
                        .map_or_else(|| lower.clone(), |st| st.stem(&lower).into_owned());
                    self.memo.entry(lower).or_insert(s)
                }
            };
            if let Some(w) = self.wanted.get(stem.as_str()) {
                found.insert(w.as_str());
                if found.len() as f64 >= self.needed {
                    return true;
                }
            }
        }
        false
    }
}

/// Lowercased tokens reduced to their stem for `lang` (unknown languages are only lowercased).
/// Used both to fill the FTS index and to build queries, so both sides agree.
pub fn stem_text(lang: &str, text: &str) -> String {
    tokens(lang, text).join(" ")
}

/// A safe FTS5 query: every token is quoted (tokens are purely alphanumeric, so nothing in the
/// user's text can be read as FTS syntax) and joined with OR; `None` when nothing is left to search.
pub fn fts_query(lang: &str, q: &str) -> Option<String> {
    let t = tokens(lang, q);
    if t.is_empty() {
        return None;
    }
    Some(
        t.iter()
            .map(|x| format!("\"{x}\""))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_answers_as_counting_the_query_in_the_text_tokens() {
        let texts = [
            "Corriendo por el parque, CORREN los perros",
            "la canción de la mañana",               // NFC
            "la cancio\u{301}n de la man\u{303}ana", // the same, decomposed
            "nada que ver con esto",
            "",
            "perro perro perro",
        ];
        let queries = [
            "corren perros",
            "canción mañana",
            "perros canción mañana",
            "zzz",
        ];
        for lang in ["es", "xx"] {
            for q in queries {
                let wanted: HashSet<String> = content_tokens(lang, q).into_iter().collect();
                for share in [0.0, 0.5, 0.67, 1.0] {
                    let needed = share * wanted.len() as f64;
                    let mut coverage = Coverage::new(lang, &wanted, needed);
                    for t in texts {
                        let have: HashSet<String> = tokens(lang, t).into_iter().collect();
                        let expected = wanted.intersection(&have).count() as f64 >= needed;
                        assert_eq!(coverage.covers(t), expected, "{lang} {q:?} {share} {t:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn spanish_stems_inflections() {
        let s = stem_text("es", "corriendo corren");
        let t: Vec<&str> = s.split(' ').collect();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0], t[1]);
    }

    #[test]
    fn unknown_language_only_lowercases_and_splits() {
        assert_eq!(stem_text("xx", "Hola, Mundo"), "hola mundo");
    }

    #[test]
    fn query_quotes_and_ors() {
        let q = fts_query("es", "vive en Medellín").expect("has tokens");
        let parts: Vec<&str> = q.split(" OR ").collect();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.starts_with('"') && p.ends_with('"')));
    }

    #[test]
    fn hostile_query_is_safe() {
        let q = fts_query("es", r#"a" OR NEAR( * -x"#).expect("has tokens");
        for part in q.split(" OR ") {
            let inner = part.trim_matches('"');
            assert!(
                inner.chars().all(char::is_alphanumeric),
                "unsafe token: {part}"
            );
        }
    }

    #[test]
    fn empty_query_is_none() {
        assert_eq!(fts_query("es", "  "), None);
        assert_eq!(fts_query("es", "***"), None);
    }
}
