//! `setup --ask --protocol jsonl`: the setup's questions as JSON lines, so Clio asks them in its
//! own screen. One line out per event, one line in per answer; see docs/protocolo-setup.md.

use std::io::{BufRead, Write};
use std::path::Path;

use clio_memory::setup::agents::{AgentId, Found};
use clio_memory::setup::model_choice::ModelChoice;
use clio_memory::setup::modes::Mode;
use clio_memory::setup::plan::Step;
use serde_json::{Value, json};

use crate::cloud_flow::key_of;
use crate::setup_flow::Screen;

/// The protocol's version, in the first line (`hello`).
pub const PROTOCOL: u32 = 1;

pub struct Jsonl<R, W> {
    input: R,
    out: W,
    /// The id of the last question; answers name it.
    last: u64,
    /// Standard input ended: every question from now on is a cancel.
    closed: bool,
    /// A step failed (`done` says so).
    failed: bool,
}

impl<R: BufRead, W: Write> Jsonl<R, W> {
    /// Says `hello` first, so Clio knows the protocol before anything else.
    pub fn new(input: R, out: W) -> Self {
        let mut s = Self {
            input,
            out,
            last: 0,
            closed: false,
            failed: false,
        };
        s.emit(json!({"kind": "hello", "protocol": PROTOCOL}));
        s
    }

    fn emit(&mut self, line: Value) {
        // a reader that went away: nothing more can be said, and its questions read as cancels
        let _ = writeln!(self.out, "{line}").and_then(|()| self.out.flush());
    }

    /// Asks `line` (with a new `id`) and waits for its answer: `None` for a cancel (`null`, or
    /// standard input closed). Lines that name another id, or that are not JSON, are skipped.
    fn ask(&mut self, mut line: Value) -> Option<Value> {
        if self.closed {
            return None;
        }
        self.last += 1;
        line["id"] = json!(self.last);
        self.emit(line);
        loop {
            let mut text = String::new();
            match self.input.read_line(&mut text) {
                Ok(0) | Err(_) => {
                    self.closed = true;
                    return None;
                }
                Ok(_) => {}
            }
            let Ok(answer) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if answer["id"].as_u64() == Some(self.last) {
                return Some(answer["answer"].clone()).filter(|a| !a.is_null());
            }
        }
    }

    /// The last line: whether every step went well.
    pub fn finish(&mut self) {
        let ok = !self.failed;
        self.emit(json!({"kind": "done", "ok": ok}));
    }
}

impl<R: BufRead, W: Write> Screen for Jsonl<R, W> {
    // `setup --ask` asks only the setup's questions: the rest of `setup` never comes here, and
    // what it would ask is answered as proposed, like `Plain` without a terminal.
    fn header(&mut self, _: &str) {}
    fn machine(&mut self, _: &str, _: &str) {}
    fn installed(&mut self, _: &Path) {}
    fn choose_agents(&mut self, found: &[Found], _: &[AgentId]) -> Option<Vec<AgentId>> {
        Some(found.iter().map(|f| f.agent).collect())
    }
    fn choose_mode(&mut self, _: &str) -> Option<Option<Mode>> {
        Some(None)
    }
    fn choose_model(&mut self, _: &[ModelChoice], current: ModelChoice) -> Option<ModelChoice> {
        Some(current)
    }

    fn confirm(&mut self, question: &str, default: bool) -> Option<bool> {
        self.ask(json!({"kind": "confirm", "key": key_of(question), "text": question, "default": default}))?
            .as_bool()
    }

    fn input(&mut self, question: &str, default: &str) -> Option<String> {
        self.ask(
            json!({"kind": "input", "key": key_of(question), "text": question, "default": default}),
        )?
        .as_str()
        .map(str::to_owned)
    }

    fn choose(&mut self, question: &str, options: &[&str], default: usize) -> Option<usize> {
        let listed: Vec<Value> = options
            .iter()
            .map(|o| json!({"key": key_of(o), "text": o}))
            .collect();
        let n = self.ask(json!({
            "kind": "choose", "key": key_of(question), "text": question,
            "options": listed, "default": default,
        }))?;
        let n = usize::try_from(n.as_u64()?).ok()?;
        (n < options.len()).then_some(n)
    }

    fn secret(&mut self, question: &str) -> Option<String> {
        self.ask(json!({"kind": "secret", "key": key_of(question), "text": question}))?
            .as_str()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    fn open_url(&mut self, url: &str) {
        self.emit(json!({"kind": "open_url", "url": url}));
    }

    fn step(&mut self, step: &Step) {
        let what = step.agent.map_or(step.what.as_str(), |a| a.label());
        let (ok, text) = match &step.outcome {
            Ok(t) => (true, t),
            Err(t) => (false, t),
        };
        self.failed |= !ok;
        self.emit(json!({"kind": "step", "what": what, "ok": ok, "text": text}));
    }

    fn download(&mut self, _: &str, _: Option<u64>) -> Box<dyn Fn(u64) + '_> {
        Box::new(|_| {})
    }

    fn note(&mut self, text: &str) {
        self.emit(json!({"kind": "note", "text": text}));
    }

    fn done(&mut self, _: &[AgentId], failed: bool) {
        self.failed |= failed;
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_flow::QUESTION;

    fn lines(out: &[u8]) -> Vec<Value> {
        String::from_utf8_lossy(out)
            .lines()
            .map(|l| serde_json::from_str(l).expect("one JSON value a line"))
            .collect()
    }

    #[test]
    fn it_says_hello_then_asks_and_reads_the_answer_by_id() {
        // a line for another id and one that is not JSON are skipped
        let input = b"{\"id\":9,\"answer\":0}\nhola\n{\"id\":1,\"answer\":1}\n{\"id\":2,\"answer\":\"  https://x#y \"}\n";
        let mut out = Vec::new();
        let mut s = Jsonl::new(&input[..], &mut out);
        assert_eq!(
            s.choose(
                QUESTION,
                &[crate::cloud_flow::CREATE, crate::cloud_flow::JOIN],
                0
            ),
            Some(1)
        );
        assert_eq!(s.secret("Código de enlace").as_deref(), Some("https://x#y"));
        s.finish();
        let said = lines(&out);
        assert_eq!(said[0], json!({"kind": "hello", "protocol": 1}));
        assert_eq!(said[1]["kind"], "choose");
        assert_eq!(said[1]["id"], 1);
        assert_eq!(said[1]["key"], "cloud.question");
        assert_eq!(said[1]["options"][1]["key"], "cloud.join");
        assert_eq!(said[2]["kind"], "secret");
        assert_eq!(said[2]["key"], "cloud.link_code");
        assert_eq!(said[3], json!({"kind": "done", "ok": true}));
    }

    #[test]
    fn a_closed_input_cancels_this_question_and_every_later_one() {
        let mut out = Vec::new();
        let mut s = Jsonl::new(&b""[..], &mut out);
        assert_eq!(s.confirm("¿Subir la memoria igual?", false), None);
        assert_eq!(
            s.input("¿Con qué nombre aparece este equipo en la nube?", "x"),
            None
        );
        // the second was never even shown
        assert_eq!(lines(&out).len(), 2);
    }

    #[test]
    fn null_a_wrong_type_or_an_option_out_of_range_is_a_cancel() {
        let input =
            b"{\"id\":1,\"answer\":null}\n{\"id\":2,\"answer\":\"si\"}\n{\"id\":3,\"answer\":7}\n";
        let mut out = Vec::new();
        let mut s = Jsonl::new(&input[..], &mut out);
        assert_eq!(s.confirm("¿Subir la memoria igual?", false), None);
        assert_eq!(s.confirm("¿Subir la memoria igual?", false), None);
        assert_eq!(s.choose(QUESTION, &["a", "b"], 0), None);
    }

    #[test]
    fn a_failed_step_makes_done_say_so() {
        let mut out = Vec::new();
        let mut s = Jsonl::new(&b""[..], &mut out);
        s.step(&Step {
            agent: None,
            what: "nube".into(),
            outcome: Err("sin conexión".into()),
        });
        s.open_url("https://dash.cloudflare.com/oauth2/auth");
        s.finish();
        let said = lines(&out);
        assert_eq!(
            said[1],
            json!({"kind": "step", "what": "nube", "ok": false, "text": "sin conexión"})
        );
        assert_eq!(
            said[2],
            json!({"kind": "open_url", "url": "https://dash.cloudflare.com/oauth2/auth"})
        );
        assert_eq!(said[3], json!({"kind": "done", "ok": false}));
    }

    #[test]
    fn every_question_of_the_cloud_has_its_key() {
        use crate::cloud_flow::key_of;
        assert_eq!(key_of(QUESTION), Some("cloud.question"));
        assert_eq!(
            key_of("2 memorias parecen llevar un secreto: ¿restaurar sin ellas?"),
            Some("cloud.restore_without_secrets")
        );
        assert_eq!(
            key_of("¿Este equipo pasa a ser el que escribe? «ark» dejará de subir."),
            Some("cloud.take_over")
        );
        assert_eq!(
            key_of(crate::cloud_flow::CONNECT_ACCOUNT),
            Some("cloud.connect_account")
        );
        assert_eq!(key_of("Cuenta A"), None);
    }
}
