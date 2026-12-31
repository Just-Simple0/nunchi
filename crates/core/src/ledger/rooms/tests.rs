use std::path::Path;

use super::*;
use crate::model::{AskOptions, EventKind, HistoryQuery, TaskQuery, TaskState, Transport};
use crate::provider::ProviderEvent;

const ROUTE: (Transport, Option<crate::inbox::Policy>) = (Transport::Local, None);

fn ledger() -> Ledger {
    Ledger::open(Path::new(":memory:")).unwrap()
}

fn strings(agents: &[&str]) -> Vec<String> {
    agents.iter().map(|&agent| agent.to_owned()).collect()
}

fn create(ledger: &Ledger, id: &str, name: &str, agents: &[&str]) -> Result<Room> {
    let new = NewRoom {
        id: id.into(),
        name: name.into(),
        agents: strings(agents),
    };
    ledger.create_room(&new, |agent| agent != "gone")
}

fn change(room_id: &str) -> RoomChange {
    RoomChange {
        room_id: room_id.into(),
        ..Default::default()
    }
}

fn archive(ledger: &Ledger, id: &str, archived: bool) -> Result<Room> {
    let mut wanted = change(id);
    wanted.archived = Some(archived);
    ledger.change_room(&wanted, |_| true)
}

fn send(ledger: &Ledger, agent: &str, prompt: &str, room: Option<&str>) -> Result<Task> {
    let options = AskOptions {
        room_id: room,
        ..Default::default()
    };
    Ok(ledger.submit_once(agent, ROUTE, prompt, options)?.task)
}

fn count(ledger: &Ledger, table: &str) -> u32 {
    ledger
        .lock()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[test]
fn a_name_is_one_line_of_1_to_80_characters_after_trimming() {
    let ledger = ledger();
    let longest = "가".repeat(80);
    let too_long = "가".repeat(81);
    for name in [
        "",
        " \u{3000} ",
        &too_long,
        "a\nb",
        "a\rb",
        "a\tb",
        "a\0b",
        "a\u{85}b",
        "a\u{2028}b",
    ] {
        let refused = create(&ledger, "r", name, &["a"]);
        assert!(matches!(refused, Err(Error::InvalidRoomName)), "{name:?}");
    }
    // Reordered, unseen, and nothing but the two characters emoji may have.
    for hidden in [
        '\u{202E}',
        '\u{2066}',
        '\u{200E}',
        '\u{61C}',
        '\u{200B}',
        '\u{2060}',
        '\u{FEFF}',
        '\u{AD}',
        '\u{3164}',
        '\u{2800}',
        '\u{E0041}',
    ] {
        let refused = create(&ledger, "r", &format!("a{hidden}b"), &["a"]);
        assert!(matches!(refused, Err(Error::InvalidRoomName)), "{hidden:?}");
    }
    // The joiner and the emoji style anywhere but inside an emoji.
    for name in [
        "\u{200D}",
        "\u{FE0F}",
        "\u{200D} \u{FE0F}",
        "a\u{200D}b",
        "a\u{FE0F}b",
        "가\u{200D}나",
        "ab\u{FE0F}",
        "\u{FE0F}ab",
        "1\u{FE0F}",
        "❤\u{FE0F}\u{FE0F}",
        "👍🏽\u{FE0F}",
        "👩\u{200D}",
        "👩\u{200D}a",
        "a\u{200D}👩",
        "👩\u{200D}\u{200D}💻",
    ] {
        let refused = create(&ledger, "r", name, &["a"]);
        assert!(matches!(refused, Err(Error::InvalidRoomName)), "{name:?}");
    }
    // Pictures beside the emoji, in the same blocks, that are none.
    let pairs = [
        ('\u{1F172}', '\u{1F173}'),
        ('\u{1F180}', '\u{1F180}'),
        ('\u{1F203}', '\u{1F203}'),
        ('\u{1F322}', '\u{1F322}'),
        ('\u{1F7EC}', '\u{1F7EC}'),
        ('\u{1F93B}', '\u{1F93B}'),
        ('\u{1FA7D}', '\u{1FA7D}'),
    ];
    for (one, two) in pairs {
        for hidden in ['\u{200D}', '\u{FE0F}'] {
            let refused = create(&ledger, "r", &format!("{one}{hidden}{two}"), &["a"]);
            assert!(matches!(refused, Err(Error::InvalidRoomName)), "{one:?}");
        }
    }
    assert_eq!(count(&ledger, "rooms"), 0);
    for (n, emoji) in [
        "❤️ 여행",
        "👩‍👩‍👧‍👦",
        "🏳️‍🌈",
        "👍🏽 1️⃣#️⃣",
        "🇰🇷",
        "👩🏽‍💻",
        "❤️‍🔥",
        "🧔‍♂️",
        "™️⚡️",
        "→ ☐ ♡",
    ]
    .iter()
    .enumerate()
    {
        let room = create(&ledger, &format!("emoji-{n}"), emoji, &["a"]).unwrap();
        assert_eq!(room.name, *emoji);
    }
    let room = create(&ledger, "r", &format!("  {longest}\n"), &["a"]).unwrap();
    assert_eq!(room.name, longest);
    let mut renamed = change("r");
    for name in [
        "a\nb",
        "\u{1F172}\u{200D}\u{1F173}",
        "\u{1F172}\u{FE0F}\u{1F173}",
    ] {
        renamed.name = Some(name.into());
        let refused = ledger.change_room(&renamed, |_| true);
        assert!(matches!(refused, Err(Error::InvalidRoomName)), "{name:?}");
        assert_eq!(load(&ledger.lock(), "r").unwrap().unwrap().name, longest);
    }
    renamed.name = Some(" 부산 여행 ".into());
    ledger.change_room(&renamed, |_| true).unwrap();
    assert_eq!(
        load(&ledger.lock(), "r").unwrap().unwrap().name,
        "부산 여행"
    );
}

#[test]
fn a_room_keeps_1_to_10_distinct_registered_agents_in_order() {
    let ledger = ledger();
    let many: Vec<String> = (0..11).map(|n| format!("a{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    for agents in [&[][..], &["a", "b", "a"], &many] {
        let refused = create(&ledger, "r", "x", agents);
        assert!(
            matches!(refused, Err(Error::InvalidRoomAgents)),
            "{agents:?}"
        );
    }
    let refused = create(&ledger, "r", "x", &["a", "gone"]);
    assert!(matches!(refused, Err(Error::UnknownProvider(agent)) if agent == "gone"));
    assert_eq!(count(&ledger, "rooms"), 0);

    create(&ledger, "ten", "x", &many[..10]).unwrap();
    create(&ledger, "r", "x", &["c", "a", "b"]).unwrap();
    let agents = |id| load(&ledger.lock(), id).unwrap().unwrap().agents;
    assert_eq!(agents("r"), ["c", "a", "b"]);
    let mut wanted = change("r");
    for (agents, registered, allowed) in [
        // An agent that is no longer registered may stay, but may not join.
        (&["b", "c"][..], &[][..], true),
        (&["b", "a"], &["b"], false),
        (&["a", "b"], &["a"], true),
        (&["a", "a"], &["a"], false),
    ] {
        wanted.agents = Some(strings(agents));
        let changed = ledger.change_room(&wanted, |agent| registered.contains(&agent));
        assert_eq!(changed.is_ok(), allowed, "{agents:?}");
    }
    assert_eq!(agents("r"), ["a", "b"]);
}

#[test]
fn repeating_a_creation_returns_its_room_and_other_content_is_refused() {
    let ledger = ledger();
    let first = create(&ledger, "r", "trip", &["a", "b"]).unwrap();
    assert_eq!(create(&ledger, "r", " trip ", &["a", "b"]).unwrap(), first);
    for (name, agents) in [("other", ["a", "b"]), ("trip", ["b", "a"])] {
        let refused = create(&ledger, "r", name, &agents);
        assert!(matches!(refused, Err(Error::RoomIdTaken)));
    }
    for id in ["", "a b", "방", &"a".repeat(65)] {
        let refused = create(&ledger, id, "x", &["a"]);
        assert!(matches!(refused, Err(Error::InvalidRoomId)), "{id:?}");
    }
    assert_eq!(count(&ledger, "rooms"), 1);
}

#[test]
fn at_most_200_rooms_are_open_and_archived_ones_do_not_count() {
    let ledger = ledger();
    for n in 0..MAX_OPEN {
        create(&ledger, &format!("r{n}"), "x", &["a"]).unwrap();
    }
    let over = create(&ledger, "over", "x", &["a"]);
    assert!(matches!(over, Err(Error::TooManyRooms)));
    // A repeated request is not a new room.
    create(&ledger, "r0", "x", &["a"]).unwrap();
    archive(&ledger, "r0", true).unwrap();
    create(&ledger, "over", "x", &["a"]).unwrap();
    let refused = archive(&ledger, "r0", false);
    assert!(matches!(refused, Err(Error::TooManyRooms)));
    let open = ledger.rooms(&RoomQuery::default()).unwrap();
    assert_eq!((open.rooms.len(), open.next), (MAX_OPEN as usize, None));
}

#[test]
fn archived_rooms_are_listed_apart_in_pages_and_can_be_restored() {
    let ledger = ledger();
    for n in 0..=MAX_OPEN {
        let id = format!("r{n:03}");
        create(&ledger, &id, "x", &["a"]).unwrap();
        archive(&ledger, &id, true).unwrap();
    }
    create(&ledger, "open", "x", &["a"]).unwrap();
    let list = |before| {
        let query = RoomQuery {
            archived: true,
            before,
            ..Default::default()
        };
        ledger.rooms(&query).unwrap()
    };
    let first = list(None);
    assert_eq!(first.rooms.len(), MAX_OPEN as usize);
    let last = list(first.next.clone());
    let mut ids: Vec<&str> = first
        .rooms
        .iter()
        .chain(&last.rooms)
        .map(|room| room.id.as_str())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!((ids.len(), last.rooms.len(), last.next), (201, 1, None));

    let mut renamed = change("r000");
    renamed.name = Some("y".into());
    let refused = ledger.change_room(&renamed, |_| true);
    assert!(matches!(refused, Err(Error::RoomArchived)));
    let restored = archive(&ledger, "r000", false).unwrap();
    assert_eq!((restored.name.as_str(), restored.archived_ms), ("x", None));
    let missing = archive(&ledger, "nowhere", true);
    assert!(matches!(missing, Err(Error::RoomNotFound(id)) if id == "nowhere"));
}

#[test]
fn a_task_is_refused_by_an_unknown_or_archived_room_and_for_an_agent_outside_it() {
    let ledger = ledger();
    create(&ledger, "r", "trip", &["a"]).unwrap();
    create(&ledger, "old", "old", &["a"]).unwrap();
    archive(&ledger, "old", true).unwrap();
    let unknown = send(&ledger, "a", "x", Some("nowhere"));
    assert!(matches!(unknown, Err(Error::RoomNotFound(_))));
    let archived = send(&ledger, "a", "x", Some("old"));
    assert!(matches!(archived, Err(Error::RoomArchived)));
    let outside = send(&ledger, "b", "x", Some("r"));
    assert!(matches!(outside, Err(Error::AgentNotInRoom)));
    // The task was inserted before its room was checked: none of it may stay.
    assert_eq!((count(&ledger, "tasks"), count(&ledger, "events")), (0, 0));

    let task = send(&ledger, "a", "x", Some("r")).unwrap();
    assert_eq!(task.room.as_ref().unwrap().name, "trip");
    assert_eq!(ledger.task(&task.id).unwrap(), Some(task));
}

#[test]
fn a_task_whose_room_cannot_be_stored_is_not_stored_either() {
    let ledger = ledger();
    create(&ledger, "r", "trip", &["a"]).unwrap();
    ledger
        .lock()
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE OF room_id ON tasks
             BEGIN SELECT RAISE(ABORT,'disk full'); END;",
        )
        .unwrap();
    let failed = send(&ledger, "a", "x", Some("r"));
    assert!(matches!(failed, Err(Error::Ledger(_))));
    assert_eq!((count(&ledger, "tasks"), count(&ledger, "events")), (0, 0));
}

#[test]
fn a_key_belongs_to_one_room() {
    let ledger = ledger();
    for id in ["r1", "r2"] {
        create(&ledger, id, "x", &["a"]).unwrap();
    }
    let ask = |room_id| {
        let options = AskOptions {
            idempotency_key: Some("k"),
            room_id,
            ..Default::default()
        };
        ledger.submit_once("a", ROUTE, "x", options)
    };
    let first = ask(Some("r1")).unwrap();
    assert!(!first.existing);
    let legacy: RoomRef = serde_json::from_str(r#"{"id":"r1","name":"x"}"#).unwrap();
    assert_eq!(first.task.room.as_ref(), Some(&legacy));
    for other in [Some("r2"), None] {
        let refused = ask(other);
        assert!(
            matches!(&refused, Err(Error::IdempotencyKeyReused { task_id, differs: "room", .. }) if *task_id == first.task.id),
            "{refused:?}"
        );
    }
    // Asking again is answered also after the room was archived.
    archive(&ledger, "r1", true).unwrap();
    let again = ask(Some("r1")).unwrap();
    assert!(again.existing);
    let mut expected = first.task;
    expected.room.as_mut().unwrap().archived = true;
    assert_eq!((again.task, count(&ledger, "tasks")), (expected, 1));
}

#[test]
fn a_room_lists_only_its_own_tasks_and_events() {
    let ledger = ledger();
    for id in ["r1", "r2"] {
        create(&ledger, id, id, &["a", "b"]).unwrap();
    }
    let mine: Vec<Task> = ["a", "b"]
        .map(|agent| send(&ledger, agent, "find 987654", Some("r1")).unwrap())
        .into();
    // Newer matches elsewhere would fill every limit below.
    for room in [Some("r2"), None] {
        for _ in 0..5 {
            let other = send(&ledger, "a", "find 987654", room).unwrap();
            let progress = ProviderEvent::Progress("find 987654".into());
            ledger.record(&other.id, &progress).unwrap();
        }
    }
    let r1 = || Some("r1".to_owned());
    let mut query = TaskQuery {
        limit: 1,
        room_id: r1(),
        ..Default::default()
    };
    let first = ledger.tasks(&query).unwrap();
    assert_eq!(first.tasks[0].id, mine[1].id);
    query.before = first.next;
    let last = ledger.tasks(&query).unwrap();
    assert_eq!((&last.tasks[0].id, last.next), (&mine[0].id, None));
    query.before = None;
    query.agent = Some("a".into());
    query.states = vec![TaskState::Submitted];
    let filtered = ledger.tasks(&query).unwrap();
    assert_eq!(filtered.tasks[0].id, mine[0].id);
    assert_eq!(filtered.next, None);
    // Words, and one too short for the index, which is looked for in another way.
    for search in [None, Some("987654"), Some("98")] {
        let query = HistoryQuery {
            search: search.map(str::to_owned),
            limit: 2,
            room_id: r1(),
            ..Default::default()
        };
        let events = ledger.history(&query).unwrap();
        let ids: Vec<&str> = events.iter().map(|event| &*event.task_id).collect();
        assert_eq!(ids, [&*mine[0].id, &*mine[1].id], "{search:?}");
        assert!(events.iter().all(|event| event.room == mine[0].room));
    }
    let everything = HistoryQuery {
        limit: 100,
        ..Default::default()
    };
    let all = ledger.history(&everything).unwrap();
    let sent = all
        .iter()
        .filter(|event| event.kind == EventKind::Submitted);
    assert_eq!(sent.clone().count(), 12);
    assert_eq!(sent.filter(|event| event.room.is_none()).count(), 5);
}

#[test]
fn an_archived_room_changes_only_in_a_request_that_restores_it() {
    let ledger = ledger();
    create(&ledger, "r", "x", &["a", "b"]).unwrap();
    let before = archive(&ledger, "r", true).unwrap();
    let with = |archived, name: Option<&str>, agents: Option<&[&str]>| RoomChange {
        room_id: "r".into(),
        name: name.map(str::to_owned),
        agents: agents.map(strings),
        archived,
        ..Default::default()
    };
    for archived in [None, Some(true)] {
        for (name, agents) in [
            (Some("y"), None),
            (None, Some(&["c"][..])),
            (Some("y"), Some(&["c"][..])),
        ] {
            let refused = ledger.change_room(&with(archived, name, agents), |_| true);
            assert!(
                matches!(refused, Err(Error::RoomArchived)),
                "{archived:?} {name:?} {agents:?}"
            );
            assert_eq!(load(&ledger.lock(), "r").unwrap().as_ref(), Some(&before));
        }
    }
    // Archiving it once more changes nothing, not even when that was.
    assert_eq!(archive(&ledger, "r", true).unwrap(), before);
    let restored = with(Some(false), Some("y"), Some(&["c"]));
    let restored = ledger.change_room(&restored, |_| true).unwrap();
    assert_eq!((restored.name.as_str(), restored.archived_ms), ("y", None));
    assert_eq!(restored.agents, ["c"]);
}

#[test]
fn listing_and_counting_rooms_never_read_the_whole_table() {
    let ledger = ledger();
    let conn = ledger.lock();
    for sql in [
        rooms_sql(&listed("")),
        rooms_sql(&listed(OLDER)),
        COUNT_OPEN.into(),
    ] {
        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .raw_query()
            .mapped(|row| row.get(3))
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let plan = plan.join("\n");
        assert!(plan.contains("INDEX rooms_listed ("), "{plan}");
        assert!(!plan.contains("SCAN rooms"), "{plan}");
        // `a` is `room_agents`, which the count does not read.
        assert_eq!(plan.contains("SEARCH a USING"), sql != COUNT_OPEN, "{plan}");
        assert!(!plan.contains("SCAN a"), "{plan}");
    }
}

#[test]
fn a_list_has_the_newest_room_first_and_its_agents_in_their_order() {
    let ledger = ledger();
    create(&ledger, "r1", "x", &["c", "a", "b"]).unwrap();
    create(&ledger, "r2", "x", &["b", "a"]).unwrap();
    // The same moment for both, so the id decides.
    let sql = "UPDATE rooms SET created_ms = 1";
    ledger.lock().execute(sql, []).unwrap();
    let rooms = ledger.rooms(&RoomQuery::default()).unwrap().rooms;
    let listed: Vec<_> = rooms
        .iter()
        .map(|room| (&*room.id, room.agents.join("")))
        .collect();
    assert_eq!(listed, [("r2", "ba".to_owned()), ("r1", "cab".to_owned())]);
}
