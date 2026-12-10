//! `temis/encoding.py`: a question, the state and the context as Temis' token ids.

use super::schema::{Question, option_text};
use tokenizers::Tokenizer;

const MAX_INSTR: usize = 160;
const MAX_OPTION: usize = 80;

/// One question's sequence and the position of each option's marker, in the options' order.
pub(crate) struct Encoded {
    pub(crate) ids: Vec<i64>,
    pub(crate) opt_pos: Vec<i64>,
}

/// `encoding.Encoder` for MrBERT's vocabulary, without the training-time shuffle.
pub(crate) struct Encoder {
    pub(crate) tok: Tokenizer,
    pub(crate) bos: u32,
    pub(crate) eos: u32,
    pub(crate) opt: u32,
    pub(crate) ctx: u32,
    pub(crate) prefix_space: bool,
}

impl Encoder {
    /// From the bytes of `tokenizer.json`.
    pub(crate) fn from_bytes(json: &[u8]) -> Result<Encoder, String> {
        let mut tok = Tokenizer::from_bytes(json).map_err(|e| e.to_string())?;
        tok.with_truncation(None).map_err(|e| e.to_string())?;
        tok.with_padding(None);
        let id = |name: &str| {
            tok.token_to_id(name)
                .ok_or_else(|| format!("the tokenizer has no {name}"))
        };
        let (bos, eos, opt, ctx) = (
            id("<s>")?,
            id("</s>")?,
            id("<|reserved_token_1|>")?,
            id("<|reserved_token_2|>")?,
        );
        let mut enc = Encoder {
            tok,
            bos,
            eos,
            opt,
            ctx,
            prefix_space: false,
        };
        // SentencePiece vocabularies that add the word-start mark themselves would turn a leading
        // space into an extra token.
        enc.prefix_space = enc.ids(" context")?.len() > enc.ids("context")?.len();
        Ok(enc)
    }

    /// `Encoder._ids`.
    pub(crate) fn ids(&self, text: &str) -> Result<Vec<u32>, String> {
        let text = match text.strip_prefix(' ') {
            Some(t) if self.prefix_space => t,
            _ => text,
        };
        let e = self.tok.encode(text, false).map_err(|e| e.to_string())?;
        Ok(e.get_ids().to_vec())
    }

    /// `Encoder.encode`. `ctx` holds the ids of `" context: " + text`. A question whose option
    /// markers would fall past `max_len` is refused: Python would gather out of range there.
    pub(crate) fn encode(
        &self,
        q: &Question,
        state: &[u32],
        ctx: Option<&[u32]>,
        max_len: usize,
    ) -> Result<Encoded, String> {
        let mut ids = vec![self.bos];
        let head = self.ids(&format!("{} question: {}", q.kind.as_str(), q.instructions))?;
        ids.extend(head.iter().take(MAX_INSTR));
        let mut opt_pos = Vec::with_capacity(q.options.len());
        for i in 0..q.options.len() {
            opt_pos.push(ids.len() as i64);
            ids.push(self.opt);
            let o = self.ids(&format!(" {}", option_text(q, i)))?;
            ids.extend(o.iter().take(MAX_OPTION));
        }
        ids.push(self.eos);
        let budget = max_len as i64 - ids.len() as i64 - 1;
        let clamp = |n: i64| n.max(0) as usize;
        match ctx {
            Some(c) => {
                let ctx_len = c.len() as i64 + 1;
                let keep =
                    (state.len() as i64).min((budget * 2).div_euclid(3).max(budget - ctx_len));
                let keep = clamp(keep);
                ids.extend(&state[..keep]);
                let room = clamp(budget - keep as i64);
                if room > 0 {
                    ids.push(self.ctx);
                    ids.extend(c.iter().take(room - 1));
                }
            }
            None => ids.extend(state.iter().take(clamp(budget))),
        }
        ids.push(self.eos);
        ids.truncate(max_len);
        if opt_pos.iter().any(|&p| p >= ids.len() as i64) {
            return Err(format!(
                "the question {} is too long: its options do not fit in {max_len} tokens",
                q.qid
            ));
        }
        Ok(Encoded {
            ids: ids.into_iter().map(i64::from).collect(),
            opt_pos,
        })
    }
}
