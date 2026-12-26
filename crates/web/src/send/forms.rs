//! The one-time ids of the forms this server handed out, and the sends nobody has seen the
//! answer to.

use std::collections::VecDeque;
use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::Arc;
use std::time::Duration;

use nunchi_core::Error;
use tokio::sync::OnceCell;
use tokio::time::Instant;

use crate::auth::random;

/// Forms remembered; an older one has to be sent again with the fresh id it gets back.
const MAX_FORMS: usize = 256;
/// Sends no browser has confirmed seeing the answer to. None is ever forgotten to make
/// room: at this many, nothing new is taken until an acknowledgement or a refusal frees a
/// place, or the server is restarted.
pub(crate) const MAX_UNCONFIRMED: usize = 1024;
/// A question has to be on screen this long to have been read: a confirmation that comes
/// sooner is the rest of a double click, and is asked again.
const READ_TIME: Duration = Duration::from_secs(1);

/// How handing the words to one agent went.
#[derive(Debug, Clone)]
pub(crate) enum Sent {
    /// The daemon made this task.
    Yes(String),
    /// The request left and no readable answer came back, so the task may or may not exist.
    Unknown,
    /// Certainly no task was made.
    No(Arc<Error>),
}

/// How a press went for each agent, in the order they were chosen.
pub(crate) type Results = Arc<[(String, Sent)]>;

/// Filled once anything may have been sent: what the press was, and how it went. The text
/// itself is not kept.
pub(super) type Cell = Arc<OnceCell<(u64, Results)>>;

/// Fingerprints of what a press sends.
pub(super) struct Words {
    /// The words together with everyone they go to.
    pub press: u64,
    /// The words with each agent on its own, which is what may have been sent before.
    pub each: Vec<(String, u64)>,
}

struct Slot {
    id: String,
    cell: Cell,
    /// The question this id was handed out to answer.
    asked: Option<Question>,
    /// Fingerprint of what the page showed with this id; nothing else may be sent with it.
    /// `None` for a composer where the reader chooses who gets the text.
    shown: Option<u64>,
}

#[derive(Clone)]
pub(super) struct Question {
    /// The press it was asked about.
    pub press: u64,
    /// Sends recorded before this one were what the question was about.
    pub covers: u64,
    /// The agents that may already have the words.
    pub about: Vec<String>,
    pub at: Instant,
}

/// What a post says about the question its form id was handed out for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Answered {
    No,
    /// The agents it was about.
    TooSoon(Vec<String>),
    /// Yes, about the sends recorded before this count to these agents.
    Yes(u64, Vec<String>),
}

struct Unconfirmed {
    form: String,
    press: u64,
    fingerprint: u64,
    /// Which send this is, counting from the start.
    number: u64,
    /// The earlier sends of the same words that its sender was asked about.
    covers: u64,
    /// Once the send is over, so that only its answer is missing: which one to end this was,
    /// counting from the start.
    over: Option<u64>,
    /// The sender was told that nobody knows whether it went, which showing that settles
    /// nothing about.
    unsure: bool,
}

/// Why nothing was sent, or nothing arrived.
pub(super) enum Stop {
    /// These agents may already have the same words: the sends recorded before this count.
    Ask(u64, Vec<String>),
    /// Too many sends are unconfirmed to remember these too.
    Full,
    /// The daemon took none of them.
    Refused(Results),
}

/// A second post of the same form repeats the answer instead of the tasks, and the same
/// words from another form are asked about first.
#[derive(Default)]
pub(crate) struct Forms {
    slots: VecDeque<Slot>,
    /// Each send whose answer no browser has shown: on its way, of unknown outcome, or sent
    /// and not yet acknowledged.
    unconfirmed: Vec<Unconfirmed>,
    recorded: u64,
    finished: u64,
    fingerprints: RandomState,
    /// Makes `issue` fail, which only a broken random source would otherwise do.
    #[cfg(test)]
    pub(crate) exhausted: bool,
    /// Makes a send panic once it is recorded.
    #[cfg(test)]
    pub(crate) panics: bool,
}

impl Forms {
    /// An id for a composer where the reader chooses.
    #[cfg(test)]
    pub fn issue(&mut self) -> std::io::Result<String> {
        self.issue_for(None, None)
    }

    pub(super) fn issue_for(
        &mut self,
        asked: Option<Question>,
        shown: Option<u64>,
    ) -> std::io::Result<String> {
        #[cfg(test)]
        if self.exhausted {
            return Err(std::io::Error::other("no more form ids"));
        }
        let id = random()?;
        if self.slots.len() == MAX_FORMS {
            self.slots.pop_front();
        }
        self.slots.push_back(Slot {
            id: id.clone(),
            cell: Cell::default(),
            asked,
            shown,
        });
        Ok(id)
    }

    #[cfg(test)]
    pub(crate) fn issued(&self) -> usize {
        self.slots.len()
    }

    /// Only comparable within this server's lifetime.
    pub(super) fn fingerprint(&self, of: impl Hash) -> u64 {
        self.fingerprints.hash_one(of)
    }

    /// The form's cell, and whether this post answers the question asked about these words.
    /// Any post spends the question, so changed words start afresh. An id is unknown to a post
    /// of another kind: one that came with something shown to all but exactly that, and the
    /// others to a post that says something was shown.
    pub(super) fn open(
        &mut self,
        id: &str,
        press: u64,
        shown: Option<u64>,
    ) -> Option<(Cell, Answered)> {
        let slot = self
            .slots
            .iter_mut()
            .find(|slot| slot.id == id && slot.shown == shown)?;
        let answered = match slot.asked.take() {
            Some(asked) if asked.press == press => {
                if asked.at.elapsed() < READ_TIME {
                    Answered::TooSoon(asked.about)
                } else {
                    Answered::Yes(asked.covers, asked.about)
                }
            }
            _ => Answered::No,
        };
        Some((slot.cell.clone(), answered))
    }

    /// The press this form is sending, or sent without anyone seeing the answer.
    pub(super) fn sending(&self, id: &str) -> Option<u64> {
        self.unconfirmed
            .iter()
            .find(|send| send.form == id)
            .map(|send| send.press)
    }

    /// Records the sends that are about to go to the daemon and returns their numbers, or
    /// says why none of them may.
    pub(super) fn begin(
        &mut self,
        id: &str,
        words: &Words,
        answered: Answered,
    ) -> Result<Vec<u64>, Stop> {
        let (covers, asked, read) = match answered {
            Answered::No => (0, Vec::new(), true),
            // A question asked too soon to have been read is asked again, whatever has
            // been acknowledged since.
            Answered::TooSoon(about) => (0, about, false),
            Answered::Yes(covers, about) => (covers, about, true),
        };
        let again = |fingerprint: u64| {
            self.unconfirmed
                .iter()
                .any(|send| send.fingerprint == fingerprint)
        };
        // An agent the question did not name got the words since: a new question.
        let unasked = |(agent, print): &(String, u64)| again(*print) && !asked.contains(agent);
        if !read || words.each.iter().any(unasked) {
            let about = words
                .each
                .iter()
                .filter(|(agent, print)| asked.contains(agent) || again(*print))
                .map(|(agent, _)| agent.clone())
                .collect();
            return Err(Stop::Ask(self.recorded, about));
        }
        if self.unconfirmed.len() + words.each.len() > MAX_UNCONFIRMED {
            return Err(Stop::Full);
        }
        let first = self.recorded;
        for (_, fingerprint) in &words.each {
            self.unconfirmed.push(Unconfirmed {
                form: id.to_owned(),
                press: words.press,
                fingerprint: *fingerprint,
                number: self.recorded,
                covers,
                over: None,
                unsure: false,
            });
            self.recorded += 1;
        }
        #[cfg(test)]
        assert!(!self.panics, "the send task fails after recording");
        Ok((first..self.recorded).collect())
    }

    /// The send is over and the daemon may have taken it.
    pub(super) fn finish(&mut self, number: u64) {
        let ended = self.finished;
        if let Some(send) = self.find(number)
            && send.over.is_none()
        {
            send.over = Some(ended);
            self.finished += 1;
        }
    }

    /// The sender is told that nobody knows whether this one went.
    pub(super) fn doubt(&mut self, number: u64) {
        if let Some(send) = self.find(number) {
            send.unsure = true;
        }
    }

    /// Everything this form was sending is over, and nobody knows how it went.
    pub(super) fn abandon(&mut self, id: &str) {
        let numbers: Vec<u64> = self
            .unconfirmed
            .iter()
            .filter(|send| send.form == id)
            .map(|send| send.number)
            .collect();
        for number in numbers {
            self.finish(number);
            self.doubt(number);
        }
    }

    fn find(&mut self, number: u64) -> Option<&mut Unconfirmed> {
        self.unconfirmed
            .iter_mut()
            .find(|send| send.number == number)
    }

    /// How many sends are over with their answer unseen, and the number that bounds them.
    pub(crate) fn unseen(&self) -> (usize, u64) {
        let over = self.unconfirmed.iter().filter(|send| send.over.is_some());
        (over.count(), self.finished)
    }

    /// Forgets, at the owner's request, the unseen sends that ended before `upto`: the ones
    /// the page counted. Nothing is sent, and a send that was still on its way then is kept,
    /// even if it has ended since.
    pub(super) fn forget(&mut self, upto: u64) -> usize {
        let before = self.unconfirmed.len();
        self.unconfirmed
            .retain(|send| send.over.is_none_or(|ended| ended >= upto));
        before - self.unconfirmed.len()
    }

    /// The daemon did not take this send.
    pub(super) fn refused(&mut self, number: u64) {
        self.unconfirmed.retain(|send| send.number != number);
    }

    /// A browser showed the answer to this form. The sends its sender had been asked about
    /// are settled with it; any made since then are not.
    pub(crate) fn acknowledge(&mut self, id: &str) {
        let (shown, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.unconfirmed)
            .into_iter()
            .partition(|send| send.form == id && !send.unsure);
        self.unconfirmed = kept;
        self.unconfirmed.retain(|send| {
            !shown
                .iter()
                .any(|shown| send.number < shown.covers && send.fingerprint == shown.fingerprint)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: u64 = 7;

    /// The words with this fingerprint, for one agent.
    fn words(fingerprint: u64) -> Words {
        Words {
            press: fingerprint,
            each: vec![("a".into(), fingerprint)],
        }
    }

    fn ask(forms: &mut Forms, form: &str, answered: Answered) -> String {
        let Err(Stop::Ask(covers, about)) = forms.begin(form, &words(WORDS), answered) else {
            panic!("expected a question");
        };
        let question = Question {
            press: WORDS,
            covers,
            about,
            at: Instant::now(),
        };
        forms.issue_for(Some(question), None).unwrap()
    }

    /// Presses the confirming id once it has been on screen for `after`.
    async fn confirm(forms: &mut Forms, question: &str, after: Duration) -> Answered {
        tokio::time::advance(after).await;
        forms.open(question, WORDS, None).unwrap().1
    }

    fn pending(forms: &Forms) -> Vec<&str> {
        forms.unconfirmed.iter().map(|send| &*send.form).collect()
    }

    /// One send nobody has seen the answer to, and a question about it for `tabs` tabs.
    fn asked(tabs: usize) -> (Forms, Vec<String>) {
        let mut forms = Forms::default();
        assert!(forms.begin("first", &words(WORDS), Answered::No).is_ok());
        let questions = (0..tabs)
            .map(|_| ask(&mut forms, "other", Answered::No))
            .collect();
        (forms, questions)
    }

    #[tokio::test(start_paused = true)]
    async fn a_confirmation_needs_a_second_to_read_the_question() {
        let (mut forms, mut questions) = asked(1);
        let mut question = questions.remove(0);
        let almost = READ_TIME - Duration::from_millis(1);
        // Clicking on and on never gets through: each question starts its own second.
        for _ in 0..5 {
            let answered = confirm(&mut forms, &question, almost).await;
            assert_eq!(answered, Answered::TooSoon(vec!["a".into()]));
            question = ask(&mut forms, &question, answered);
        }
        assert_eq!(pending(&forms), ["first"]);
        let answered = confirm(&mut forms, &question, READ_TIME).await;
        assert!(forms.begin(&question, &words(WORDS), answered).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_hasty_confirmation_is_asked_again_even_after_an_acknowledgement() {
        let (mut forms, questions) = asked(1);
        forms.acknowledge("first");
        let answered = confirm(&mut forms, &questions[0], Duration::ZERO).await;
        assert!(matches!(
            forms.begin(&questions[0], &words(WORDS), answered),
            Err(Stop::Ask(_, about)) if about == ["a"]
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn one_confirmed_send_does_not_settle_another_confirmed_since_the_question() {
        let (mut forms, questions) = asked(2);
        for question in &questions {
            let answered = confirm(&mut forms, question, READ_TIME).await;
            assert!(forms.begin(question, &words(WORDS), answered).is_ok());
        }
        // The second tab's send is shown; the first tab's stays unknown, the original is settled.
        forms.acknowledge(&questions[1]);
        assert_eq!(pending(&forms), [&*questions[0]]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_acknowledgement_of_the_first_send_keeps_the_confirmed_one() {
        let (mut forms, questions) = asked(1);
        let answered = confirm(&mut forms, &questions[0], READ_TIME).await;
        assert!(forms.begin(&questions[0], &words(WORDS), answered).is_ok());
        forms.acknowledge("first");
        assert_eq!(pending(&forms), [&*questions[0]]);
    }

    #[test]
    fn forgetting_keeps_a_send_that_is_still_on_its_way() {
        let mut forms = Forms::default();
        let over = forms.begin("over", &words(WORDS), Answered::No);
        forms.finish(over.ok().unwrap()[0]);
        assert!(
            forms
                .begin("flying", &words(WORDS + 1), Answered::No)
                .is_ok()
        );
        assert_eq!(forms.forget(forms.unseen().1), 1);
        assert_eq!(pending(&forms), ["flying"]);
    }

    #[test]
    fn a_confirmation_does_not_cover_an_agent_the_question_did_not_name() {
        let mut forms = Forms::default();
        let both = Words {
            press: 1,
            each: vec![("a".into(), WORDS), ("b".into(), WORDS + 1)],
        };
        assert!(forms.begin("first", &words(WORDS), Answered::No).is_ok());
        let asked = forms.begin("form", &both, Answered::No);
        let Err(Stop::Ask(covers, about)) = asked else {
            panic!("expected a question");
        };
        assert_eq!(about, ["a"]);
        // Another tab hands the same words to the second agent before the question is answered.
        assert!(forms.begin("tab", &words(WORDS + 1), Answered::No).is_ok());
        let again = forms.begin("form", &both, Answered::Yes(covers, about));
        assert!(matches!(again, Err(Stop::Ask(_, about)) if about == ["a", "b"]));
    }

    #[test]
    fn showing_an_answer_does_not_settle_the_sends_it_calls_unconfirmed() {
        let mut forms = Forms::default();
        let both = Words {
            press: 1,
            each: vec![("a".into(), WORDS), ("b".into(), WORDS + 1)],
        };
        let numbers = forms.begin("form", &both, Answered::No).ok().unwrap();
        forms.finish(numbers[0]);
        forms.doubt(numbers[1]);
        forms.acknowledge("form");
        assert_eq!(forms.unconfirmed.len(), 1);
        assert_eq!(forms.unconfirmed[0].number, numbers[1]);
    }
}
