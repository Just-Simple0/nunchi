use std::collections::BTreeSet;

use nunchi_core::ipc::Client;
use nunchi_core::model::TaskRef;
use nunchi_core::run::Relay;

use super::*;

const STOPS: [RunStop; 12] = [
    RunStop::Done,
    RunStop::Failed,
    RunStop::Waiting,
    RunStop::RouteOff,
    RunStop::Refused,
    RunStop::TooLong,
    RunStop::Unknown,
    RunStop::Archived,
    RunStop::Changed,
    RunStop::Switched,
    RunStop::Pressed,
    RunStop::Restarted,
];

#[test]
fn every_reason_a_run_stopped_for_is_said_in_its_own_words_and_offers_no_stop() {
    let (app, _) = App::new(Client::new("unused".into()), 1, None).unwrap();
    for lang in [Lang::Ko, Lang::En] {
        let mut said = BTreeSet::new();
        for stop in std::iter::once(None).chain(STOPS.map(Some)) {
            let room = Room {
                id: "r".into(),
                name: "trip".into(),
                agents: vec!["<a>".into(), "b".into()],
                created_ms: 0,
                archived_ms: None,
                relay: Relay::default(),
                run: Some(Run {
                    id: "run-1".into(),
                    step: 1,
                    hand_overs: 3,
                    task: TaskRef {
                        id: "t".into(),
                        agent: "<a>".into(),
                    },
                    stop,
                }),
            };
            let line = status(lang, &app, &room).into_string();
            assert_eq!(line.contains("run-1"), stop.is_none(), "{line}");
            assert!(!line.contains("<a>"), "{line}");
            let korean = line.contains(|ch| ('가'..='힣').contains(&ch));
            assert_eq!(korean, lang == Lang::Ko, "{line}");
            // Without the attribute that names the reason to a machine.
            let words = line.split_once('>').unwrap().1.to_owned();
            assert!(said.insert(words), "{stop:?} reads like another");
        }
    }
}
