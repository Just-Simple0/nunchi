//! What the thread's messages mean, without a clock or network.

use super::*;
use crate::slack::thread::Update;

const DONE: &str = "[nunchi:done 0123]";

struct Reader {
    thread: Thread,
    start: Instant,
}

impl Reader {
    fn new() -> Self {
        Self {
            thread: Thread::new(DONE.into(), Duration::from_secs(120)),
            start: Instant::now(),
        }
    }

    /// One poll `second` seconds in that found these texts, posted in this order.
    fn read(&mut self, second: u64, texts: &[&str]) -> Update {
        let snapshot = texts
            .iter()
            .enumerate()
            .map(|(index, text)| (format!("1000.{index:06}"), (*text).to_owned()))
            .collect();
        let now = self.start + Duration::from_secs(second);
        self.thread.update(now, snapshot)
    }
}

fn progress(texts: &[&str]) -> Update {
    Update {
        progress: texts.iter().map(|text| (*text).to_owned()).collect(),
        reply: None,
    }
}

#[test]
fn split_answer_is_joined_without_the_interim_note() {
    let (first, second) = ("a".repeat(3_900), "b".repeat(2_950));
    let last = format!("end\n{DONE}");
    let mut reader = Reader::new();
    reader.read(0, &["checking...", &first]);
    let update = reader.read(5, &["checking...", &first, &second, &last]);
    assert_eq!(update.reply.unwrap(), format!("{first}\n{second}\nend"));
    assert_eq!(update.progress, ["checking..."]);
    // A long message that a short note separates from the answer is not part of it.
    let update = Reader::new().read(0, &[&first, "checking...", &last]);
    assert_eq!(update.reply.unwrap(), "end");
    assert_eq!(update.progress, [first.as_str(), "checking..."]);
}

#[test]
fn answer_split_at_paragraphs_keeps_every_part() {
    // The lengths of a real answer.
    let note = "작".repeat(25);
    let (first, second) = ("가".repeat(1_888), "나".repeat(2_017));
    let end = "다".repeat(1_231 - DONE.len() - 1);
    let last = format!("{end}\n{DONE}");
    assert_eq!(last.chars().count(), 1_231);
    let mut reader = Reader::new();
    reader.read(0, &[&note, &first]);
    let update = reader.read(5, &[&note, &first, &second, &last]);
    assert_eq!(update.reply.unwrap(), format!("{first}\n{second}\n{end}"));
    assert_eq!(update.progress, [note]);
}

#[test]
fn numbered_list_split_across_messages_keeps_its_numbers() {
    let item = |text: &str| json!({"type": "rich_text_section", "elements": [{"type": "text", "text": text}]});
    let list = |offset: usize, items: &[&str]| {
        let items: Vec<_> = items.iter().map(|text| item(text)).collect();
        let list = json!({"type": "rich_text_list", "style": "ordered", "indent": 0,
            "offset": offset, "border": 0, "elements": items});
        json!([{"type": "rich_text", "block_id": "b", "elements": [list]}])
    };
    let long = "가".repeat(500);
    let middle = crate::slack::blocks::plain("flat", list(7, &[&long, "아홉"]));
    let mut end = list(14, &["열다섯", "열여섯"]);
    let elements = end[0]["elements"].as_array_mut().unwrap();
    elements.push(item(DONE));
    let end = crate::slack::blocks::plain("flat", end);
    assert_eq!(
        Reader::new().read(0, &[&middle, &end]).reply.unwrap(),
        format!("8. {long}\n9. 아홉\n15. 열다섯\n16. 열여섯")
    );
}

#[test]
fn marker_alone_completes_the_answer_before_it() {
    let update = Reader::new().read(0, &["checking...", "the answer", DONE]);
    assert_eq!(update.reply.unwrap(), "the answer");
    assert_eq!(update.progress, ["checking..."]);
    assert_eq!(Reader::new().read(0, &[DONE]).reply.unwrap(), "");
}

#[test]
fn only_this_tasks_marker_completes_and_what_follows_it_is_dropped() {
    for text in ["old [nunchi:done 9999]", "[nunchi:done 0123"] {
        assert_eq!(Reader::new().read(0, &[text]).reply, None, "{text}");
    }
    for text in [
        format!("answer {DONE}"),
        // As real answers arrived: the line break became two spaces, and Slack added a footer.
        format!("answer  {DONE}"),
        format!("answer  {DONE} *다음을 사용하여 보냄* Muse"),
        format!("answer\n{DONE}\n_Sent using_ Muse"),
        format!("answer\n*{DONE}* \n"),
        format!("\nanswer\n```{DONE}```"),
        format!("{DONE}answer {DONE}"),
    ] {
        assert_eq!(Reader::new().read(0, &[&text]).reply.unwrap(), "answer");
    }
    let duet = format!("Claude: 56이에요.  {DONE} *다음을 사용하여 보냄* Claude");
    assert_eq!(
        Reader::new().read(0, &[&duet]).reply.unwrap(),
        "Claude: 56이에요."
    );
    let code = format!("```code```\n{DONE}");
    assert_eq!(Reader::new().read(0, &[&code]).reply.unwrap(), "```code```");
    let alone = format!("{DONE} *다음을 사용하여 보냄* Muse");
    let update = Reader::new().read(0, &["the answer", &alone]);
    assert_eq!(update.reply.unwrap(), "the answer");
}

#[test]
fn edits_are_recorded_once_they_settle_and_never_twice() {
    let mut reader = Reader::new();
    assert_eq!(reader.read(0, &["Hel"]), progress(&[]));
    assert_eq!(reader.read(5, &["Hello"]), progress(&[]));
    assert_eq!(reader.read(10, &["Hello"]), progress(&["Hello"]));
    assert_eq!(reader.read(15, &["Hello"]), progress(&[]));
    assert_eq!(reader.read(20, &["Hello again"]), progress(&[]));
    assert_eq!(
        reader.read(25, &["Hello again"]),
        progress(&["Hello again"])
    );
    // The final edit adds the marker to a message that was already recorded.
    let last = format!("Hello again, done {DONE}");
    let update = reader.read(30, &[&last]);
    assert_eq!(update.reply.unwrap(), "Hello again, done");
    assert_eq!(update.progress, [""; 0]);
}

#[test]
fn quiet_time_counts_from_the_last_change_and_needs_an_answer() {
    let mut reader = Reader::new();
    assert_eq!(reader.read(500, &[]), progress(&[]));
    reader.read(600, &["one"]);
    reader.read(700, &["one", "two"]);
    reader.read(800, &["one", "two, edited"]);
    assert_eq!(reader.read(919, &["one", "two, edited"]).reply, None);
    let update = reader.read(920, &["one", "two, edited"]);
    assert_eq!(update.reply.unwrap(), "two, edited");
    assert_eq!(update.progress, [""; 0]);
}
