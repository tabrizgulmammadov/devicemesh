//! Scheduled commands (`/schedule`) and their time zone (`/timezone`). Bot-side only: at the
//! set time the bot queues the same signed command that the owner would type.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{OWNER, msg, temp_dir};
use devicemesh_bot::i18n::Lang;
use devicemesh_bot::schedule::{
    MAX_SCHEDULES, MISSED_MS, Planned, clock, next_at, parse_offset, parse_time, zone,
};
use devicemesh_bot::*;
use devicemesh_protocol::*;
use devicemesh_release::Version;

/// 2027-01-15 08:00:00 UTC.
const NOW: u64 = 1_800_000_000_000;
const MIN: u64 = 60 * 1000;
const HOUR: u64 = 60 * MIN;
const DAY: u64 = 24 * HOUR;

fn setup() -> (Paths, Bot) {
    let paths = Paths::new(temp_dir("botschedule"));
    let out = init(
        &paths,
        InitInput {
            bot_username: "devicemesh_test_bot",
            bot_token: "123:token".into(),
            now_ms: NOW,
        },
    )
    .unwrap();
    let token = out.start_link.rsplit_once("?start=").unwrap().1.to_owned();
    let mut bot = Bot::open(&paths).unwrap();
    bot.handle(&msg(1, &format!("/start {token}")), NOW)
        .unwrap();
    bot.set_lang(Lang::En, true).unwrap();
    (paths, bot)
}

struct Next(i64);
impl Next {
    fn say_at(&mut self, bot: &mut Bot, text: &str, now: u64) -> String {
        self.0 += 1;
        bot.handle(&msg(self.0, text), now).unwrap().unwrap().1
    }

    fn say(&mut self, bot: &mut Bot, text: &str) -> String {
        self.say_at(bot, text, NOW)
    }
}

/// A paired and approved device with this alias, agent 1.8.1.
fn approved(bot: &mut Bot, n: &mut Next, alias: &str) -> DeviceId {
    let code = common::code_of(bot);
    let key = generate_signing_key().unwrap();
    let id = DeviceId::new();
    let req = PairRequest {
        pairing_id: code.pairing_id,
        owner_id: code.owner_id,
        device_id: id,
        device_public_key: key_to_text(&key.verifying_key()),
        alias: alias.into(),
        os: "windows".into(),
        os_version: String::new(),
        agent_version: "1.8.1".into(),
        addresses: Addresses {
            local: vec![std::net::Ipv4Addr::LOCALHOST.into()],
            port: Some(47100),
            ..Addresses::default()
        },
        created_at: NOW,
        mac: pair_mac(&code, id, &key.verifying_key()),
    };
    let env = Envelope::seal(Kind::Pair, &req, &key).unwrap();
    common::accept(bot, &env, NOW + 1).unwrap().unwrap();
    n.say(bot, &format!("/approve {id}"));
    id
}

/// The confirm command of the last question.
fn confirm_of(bot: &mut Bot) -> String {
    match bot.take_keys() {
        Keys::Commands(c) => {
            assert_eq!(c.len(), 1);
            c[0].clone()
        }
        _ => panic!("no confirm button"),
    }
}

#[test]
fn times_and_offsets_read_and_show() {
    assert_eq!(parse_time("03:00"), Some(180));
    assert_eq!(parse_time("3:05"), Some(185));
    assert_eq!(parse_time("00:00"), Some(0));
    assert_eq!(parse_time("23:59"), Some(23 * 60 + 59));
    for bad in [
        "24:00", "12:60", "3", "03:0", "003:00", "-1:00", "ab:cd", "03:00:00", "",
    ] {
        assert_eq!(parse_time(bad), None, "{bad}");
    }
    assert_eq!(clock(185), "03:05");

    assert_eq!(parse_offset("+04:00"), Some(240));
    assert_eq!(parse_offset("+4"), Some(240));
    assert_eq!(parse_offset("UTC+4"), Some(240));
    assert_eq!(parse_offset("utc-03:30"), Some(-210));
    assert_eq!(parse_offset("+0530"), Some(330));
    assert_eq!(parse_offset("+05:45"), Some(345));
    assert_eq!(parse_offset("+14:00"), Some(840));
    assert_eq!(parse_offset("-12:00"), Some(-720));
    assert_eq!(parse_offset("0"), Some(0));
    assert_eq!(parse_offset("UTC"), Some(0));
    for bad in [
        "4", "+15:00", "-12:30", "+04:10", "+04:60", "Baku", "+", "+4:00:00",
    ] {
        assert_eq!(parse_offset(bad), None, "{bad}");
    }
    assert_eq!(zone(240), "UTC+04:00");
    assert_eq!(zone(-210), "UTC-03:30");
    assert_eq!(zone(0), "UTC+00:00");
}

#[test]
fn the_next_time_follows_the_offset_and_crosses_midnight() {
    // NOW is 08:00 UTC.
    assert_eq!(next_at(NOW, 9 * 60, 0), NOW + HOUR);
    // The very minute counts as passed: tomorrow.
    assert_eq!(next_at(NOW, 8 * 60, 0), NOW + DAY);
    assert_eq!(next_at(NOW + 1, 8 * 60, 0), NOW + DAY);
    // UTC+04:00: 12:00 on the owner's clock; 03:00 is tomorrow, 23:00 UTC today.
    assert_eq!(next_at(NOW, 3 * 60, 240), NOW + 15 * HOUR);
    assert_eq!(next_at(NOW, 13 * 60, 240), NOW + HOUR);
    // UTC-05:00: 03:00 on the owner's clock.
    assert_eq!(next_at(NOW, 3 * 60, -300), NOW + DAY);
    assert_eq!(next_at(NOW, 2 * 60 + 59, -300), NOW + DAY - MIN);
    assert_eq!(next_at(NOW, 23 * 60 + 30, -300), NOW + 20 * HOUR + 30 * MIN);
    // UTC+14:00: 22:00, so midnight is in 2 hours, on the next day of the owner's calendar.
    assert_eq!(next_at(NOW, 0, 840), NOW + 2 * HOUR);
    // UTC-12:00: 20:00.
    assert_eq!(next_at(NOW, 0, -720), NOW + 4 * HOUR);
    // UTC+05:45: 13:45.
    assert_eq!(next_at(NOW, 14 * 60, 345), NOW + 15 * MIN);
}

#[test]
fn a_status_schedule_runs_once_like_the_typed_command() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "Office PC");
    let reply = n.say(&mut bot, "/schedule Office PC 09:00 status");
    assert_eq!(
        reply,
        "Added schedule #1. I will ask Office PC for its status today at 09:00 (UTC+00:00).\n\
         /schedule lists the schedules; /schedule cancel 1 removes this one."
    );
    assert!(bot.take_dials().is_empty());
    let s = &bot.state.schedules[0];
    assert_eq!(
        (s.device, s.op, s.at, s.daily, s.next),
        (id, Planned::Status, 540, false, NOW + HOUR)
    );

    // Not due yet.
    assert!(bot.schedule_checks(NOW + HOUR - 1).unwrap().is_empty());
    assert!(bot.take_dials().is_empty());

    let notes = bot.schedule_checks(NOW + HOUR + MIN).unwrap();
    assert_eq!(
        notes,
        vec![(
            OWNER,
            "Scheduled (#1, 09:00 UTC+00:00): /status Office PC".to_owned()
        )]
    );
    let dials = bot.take_dials();
    assert_eq!(dials.len(), 1);
    let d = &dials[0];
    assert_eq!(
        (d.op, d.target.device_id, d.chat_id),
        (Op::Status, id, OWNER)
    );
    // The typed command's path: not a quiet check, so the reply goes to the chat.
    assert!(!d.version_check && !d.watch_check && !d.probe);
    // Once: gone.
    assert!(bot.state.schedules.is_empty());
    assert!(bot.schedule_checks(NOW + DAY + HOUR).unwrap().is_empty());
    assert!(bot.take_dials().is_empty());
}

#[test]
fn a_restart_schedule_asks_once_and_then_repeats_every_day() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "BIKI-DEV-10-T");
    n.say(&mut bot, "/timezone +04:00");

    let ask = n.say(&mut bot, "/schedule BIKI-DEV-10-T daily 03:00 restart");
    assert!(
        ask.starts_with(
            "Add this schedule?\nBIKI-DEV-10-T will be restarted every day at 03:00 (UTC+04:00).\n"
        ),
        "{ask}"
    );
    assert!(
        ask.contains("open apps on it close without saving"),
        "{ask}"
    );
    let confirm = confirm_of(&mut bot);
    assert_eq!(
        confirm,
        format!("/schedule {id} daily 03:00 restart confirm")
    );
    assert!(ask.ends_with(&confirm), "{ask}");
    assert!(bot.state.schedules.is_empty(), "nothing before the confirm");

    let done = n.say(&mut bot, &confirm);
    assert!(
        done.starts_with(
            "Added schedule #1. BIKI-DEV-10-T will be restarted every day at 03:00 (UTC+04:00)."
        ),
        "{done}"
    );
    assert!(bot.take_dials().is_empty(), "nothing is sent now");
    // 03:00 at UTC+04:00 is 23:00 UTC; NOW is 08:00 UTC.
    let first = NOW + 15 * HOUR;
    assert_eq!(bot.state.schedules[0].next, first);

    // It survives a restart of the bot.
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.state.schedules.len(), 1);
    assert_eq!(bot.time_zone(), 240);

    for day in 0..3 {
        let at = first + day * DAY + MIN;
        let notes = bot.schedule_checks(at).unwrap();
        assert_eq!(
            notes,
            vec![(
                OWNER,
                "Scheduled (#1, 03:00 UTC+04:00): /restart BIKI-DEV-10-T".to_owned()
            )],
            "day {day}"
        );
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!((dials[0].op, dials[0].target.device_id), (Op::Restart, id));
        assert_eq!(bot.state.schedules[0].next, first + (day + 1) * DAY);
        // Twice in the same minute sends nothing more.
        assert!(bot.schedule_checks(at + MIN).unwrap().is_empty());
        assert!(bot.take_dials().is_empty());
    }
    // The next day is saved in the state file.
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.state.schedules[0].next, first + 3 * DAY);
    assert!(
        bot.schedule_checks(first + 3 * DAY - MIN)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_confirm_counts_only_for_the_question_just_asked() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "Nas");

    // A confirm with no question asks the question.
    let ask = n.say(&mut bot, &format!("/schedule {id} 03:00 shutdown confirm"));
    assert!(
        ask.starts_with("Add this schedule?\nNas will be shut down tomorrow at 03:00 (UTC+00:00)."),
        "{ask}"
    );
    assert!(
        ask.contains("It stays off until someone turns it on."),
        "{ask}"
    );
    assert!(bot.state.schedules.is_empty());
    let confirm = confirm_of(&mut bot);

    // Another time does not take this confirm, and the question is used up.
    let other = n.say(&mut bot, &format!("/schedule {id} 04:00 shutdown confirm"));
    assert!(other.starts_with("Add this schedule?"), "{other}");
    assert!(bot.state.schedules.is_empty());
    let other = confirm_of(&mut bot);
    assert_ne!(other, confirm);

    // Too late: asked again.
    let late = n.say_at(&mut bot, &other, NOW + CONFIRM_TTL_MS + 1);
    assert!(late.starts_with("Add this schedule?"), "{late}");
    assert!(bot.state.schedules.is_empty());
    let again = confirm_of(&mut bot);
    let done = n.say_at(&mut bot, &again, NOW + CONFIRM_TTL_MS + 2);
    assert!(
        done.starts_with("Added schedule #1. Nas will be shut down tomorrow at 04:00 (UTC+00:00)."),
        "{done}"
    );

    // The same schedule twice is refused.
    let twice = n.say(&mut bot, "/schedule nas 04:00 shutdown");
    assert_eq!(
        twice,
        "This schedule already exists: #1. /schedule lists the schedules."
    );

    // Status and uptime ask nothing; update asks.
    assert!(
        n.say(&mut bot, "/schedule Nas daily 12:00 uptime")
            .starts_with("Added schedule #2.")
    );
    let up = n.say(&mut bot, "/schedule Nas daily 02:00 update");
    assert!(
        up.contains("Nas will be updated to the newest release every day at 02:00 (UTC+00:00)."),
        "{up}"
    );
    assert!(
        up.contains("I send the newest release that I know of"),
        "{up}"
    );
    assert_eq!(bot.state.schedules.len(), 2);
}

#[test]
fn the_list_cancel_and_bad_lines() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "Nas");
    let empty = n.say(&mut bot, "/schedule");
    assert!(
        empty.starts_with("No schedules yet.\nA schedule sends a command"),
        "{empty}"
    );
    assert!(empty.contains("Times are in UTC+00:00"), "{empty}");

    n.say(&mut bot, "/schedule Nas 09:30 uptime");
    n.say(&mut bot, "/schedule Nas daily 07:00 status");
    let list = n.say(&mut bot, "/schedule");
    assert_eq!(
        list,
        "Schedules:\n\
         #1: I will ask Nas for its uptime today at 09:30 (UTC+00:00).\n\
         #2: I will ask Nas for its status every day at 07:00 (UTC+00:00).\n\
         /schedule cancel ID removes one. /schedule NAME daily 03:00 restart adds one."
    );

    assert_eq!(
        n.say(&mut bot, "/schedule cancel 1"),
        "Removed schedule #1. Nothing more is sent for it."
    );
    assert_eq!(
        n.say(&mut bot, "/schedule cancel #9"),
        "There is no schedule #9. /schedule lists them with their numbers."
    );
    assert_eq!(bot.state.schedules.len(), 1);
    assert_eq!(bot.state.schedules[0].id, 2);
    // The next number follows the highest one.
    assert!(
        n.say(&mut bot, "/schedule Nas 10:00 uptime")
            .starts_with("Added schedule #3.")
    );

    assert!(
        n.say(&mut bot, "/schedule Nas 25:00 restart")
            .starts_with("Send the time as HH:MM")
    );
    assert!(
        n.say(&mut bot, "/schedule Nas 03:00 reboot")
            .starts_with("A schedule sends one of these commands")
    );
    assert!(
        n.say(&mut bot, "/schedule Nas 03:00")
            .starts_with("A schedule sends a command")
    );
    assert!(
        n.say(&mut bot, "/schedule 03:00 restart")
            .starts_with("A schedule sends a command")
    );
    assert!(
        n.say(&mut bot, "/schedule Nope 03:00 status")
            .starts_with("No approved device matches.")
    );
}

#[test]
fn at_most_twenty_schedules() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "Nas");
    for i in 0..MAX_SCHEDULES {
        let r = n.say(&mut bot, &format!("/schedule Nas daily {:02}:00 status", i));
        assert!(r.starts_with("Added schedule"), "{r}");
    }
    let full = n.say(&mut bot, "/schedule Nas daily 23:00 status");
    assert_eq!(
        full,
        "You have 20 schedules, the most there can be. Remove one first with /schedule cancel ID."
    );
    assert_eq!(bot.state.schedules.len(), MAX_SCHEDULES);
    n.say(&mut bot, "/schedule cancel 5");
    assert!(
        n.say(&mut bot, "/schedule Nas daily 23:00 status")
            .starts_with("Added schedule #21.")
    );
}

#[test]
fn a_run_missed_while_the_bot_was_down_is_not_sent_late() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "Nas");
    n.say(&mut bot, "/schedule Nas 09:00 uptime");
    n.say(&mut bot, "/schedule Nas daily 09:00 status");
    drop(bot);

    // Within 10 minutes it still runs.
    {
        let mut bot = Bot::open(&paths).unwrap();
        let notes = bot.schedule_checks(NOW + HOUR + MISSED_MS).unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(bot.take_dials().len(), 2);
    }

    let (paths, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "Nas");
    n.say(&mut bot, "/schedule Nas 09:00 uptime");
    n.say(&mut bot, "/schedule Nas daily 09:00 status");
    drop(bot);
    // The bot comes back at 09:11.
    let mut bot = Bot::open(&paths).unwrap();
    let notes = bot.schedule_checks(NOW + HOUR + MISSED_MS + MIN).unwrap();
    assert_eq!(
        notes,
        vec![
            (
                OWNER,
                "Missed (#1, 09:00 UTC+00:00): /uptime Nas. The bot was not running then, so it \
                 is not sent late. This one-time schedule is removed."
                    .to_owned()
            ),
            (
                OWNER,
                "Missed (#2, 09:00 UTC+00:00): /status Nas. The bot was not running then, so it \
                 is not sent late. The daily schedule stays."
                    .to_owned()
            ),
        ]
    );
    assert!(bot.take_dials().is_empty());
    assert_eq!(bot.state.schedules.len(), 1);
    assert_eq!(bot.state.schedules[0].next, NOW + HOUR + DAY);
    // Saved: a second start does not tell it again.
    let mut bot = Bot::open(&paths).unwrap();
    assert!(bot.schedule_checks(NOW + 2 * HOUR).unwrap().is_empty());
    // Down for days: one note, and the next run is the coming one.
    let later = NOW + HOUR + 3 * DAY + 2 * HOUR;
    assert_eq!(bot.schedule_checks(later).unwrap().len(), 1);
    assert_eq!(bot.state.schedules[0].next, NOW + HOUR + 4 * DAY);
}

#[test]
fn an_update_schedule_sends_the_newest_release_it_knows_then() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "Nas");
    n.say(&mut bot, "/schedule Nas daily 09:00 update");
    let confirm = confirm_of(&mut bot);
    n.say(&mut bot, &confirm);

    // No release known.
    let notes = bot.schedule_checks(NOW + HOUR).unwrap();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0]
            .1
            .contains("Not sent: the newest release is not known yet."),
        "{notes:?}"
    );
    assert!(bot.take_dials().is_empty());

    // A newer release than the agent's 1.8.1.
    bot.latest_release = Version::parse("1.9.0");
    let notes = bot.schedule_checks(NOW + HOUR + DAY).unwrap();
    assert_eq!(
        notes[0].1,
        "Scheduled (#1, 09:00 UTC+00:00): /update Nas 1.9.0"
    );
    let dials = bot.take_dials();
    assert_eq!(dials.len(), 1);
    assert_eq!(
        (dials[0].op, dials[0].target.device_id),
        (Op::Update(Version::parse("1.9.0").unwrap()), id)
    );

    // The device already runs the newest release.
    bot.latest_release = Version::parse("1.8.1");
    let notes = bot.schedule_checks(NOW + HOUR + 2 * DAY).unwrap();
    assert!(
        notes[0]
            .1
            .ends_with("Not sent: Nas already runs 1.8.1, the newest release."),
        "{notes:?}"
    );
    assert!(bot.take_dials().is_empty());
}

#[test]
fn the_time_zone_moves_the_schedules_and_shows_in_every_text() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "BIKI-DEV-10-T");
    assert!(
        n.say(&mut bot, "/timezone")
            .starts_with("Time zone for schedules: UTC+00:00.")
    );
    n.say(&mut bot, "/schedule BIKI-DEV-10-T daily 03:00 status");
    assert_eq!(bot.state.schedules[0].next, NOW + 19 * HOUR);

    let set = n.say(&mut bot, "/timezone +04:00");
    assert!(
        set.starts_with(
            "The time zone for schedules is now UTC+04:00. The schedules keep their clock times in it.\n\
             Schedules:\n#1: I will ask BIKI-DEV-10-T for its status every day at 03:00 (UTC+04:00)."
        ),
        "{set}"
    );
    assert_eq!(bot.state.schedules[0].next, NOW + 15 * HOUR);
    assert!(
        n.say(&mut bot, "/timezone Baku")
            .starts_with("The time zone was not changed.")
    );
    assert_eq!(bot.time_zone(), 240);

    // Azerbaijani and Russian.
    n.say(&mut bot, "/schedule BIKI-DEV-10-T daily 03:00 restart");
    let confirm = confirm_of(&mut bot);
    n.say(&mut bot, &confirm);
    bot.set_lang(Lang::Az, true).unwrap();
    let list = n.say(&mut bot, "/schedule");
    assert!(
        list.contains("#2: BIKI-DEV-10-T hər gün 03:00-da (UTC+04:00) yenidən başladılacaq."),
        "{list}"
    );
    assert!(
        list.contains(
            "#1: BIKI-DEV-10-T cihazının vəziyyəti hər gün 03:00-da (UTC+04:00) soruşulacaq."
        ),
        "{list}"
    );
    n.say(&mut bot, "/schedule BIKI-DEV-10-T 12:45 uptime");
    let list = n.say(&mut bot, "/schedule");
    assert!(
        list.contains(
            "#3: BIKI-DEV-10-T cihazının işləmə müddəti bu gün 12:45-də (UTC+04:00) soruşulacaq."
        ),
        "{list}"
    );
    bot.set_lang(Lang::Ru, true).unwrap();
    let list = n.say(&mut bot, "/schedule");
    assert!(
        list.contains("#2: Я перезагружу BIKI-DEV-10-T каждый день в 03:00 (UTC+04:00)."),
        "{list}"
    );

    // Saved in the state file.
    drop(bot);
    let bot = Bot::open(&paths).unwrap();
    assert_eq!((bot.time_zone(), bot.state.schedules.len()), (240, 3));
}

#[test]
fn empty_schedules_and_utc_are_not_written_and_the_page_gets_the_list() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let id = approved(&mut bot, &mut n, "Nas");
    let raw = std::fs::read_to_string(paths.state()).unwrap();
    assert!(
        !raw.contains("schedules") && !raw.contains("tz_minutes"),
        "{raw}"
    );
    n.say(&mut bot, "/schedule Nas 09:00 status");
    assert!(
        std::fs::read_to_string(paths.state())
            .unwrap()
            .contains("\"schedules\"")
    );
    assert!(bot.app_snapshot(NOW)["tz"] == "UTC+00:00");
    let row = bot.app_snapshot(NOW)["d"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == id.to_string())
        .unwrap()
        .clone();
    assert_eq!(row["pl"], serde_json::json!([[1, 0, "09:00", "status"]]));
}

#[test]
fn a_group_schedule_asks_with_the_members_and_runs_for_the_group_as_it_is_then() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let a = approved(&mut bot, &mut n, "Alpha");
    let b = approved(&mut bot, &mut n, "Beta");
    let c = approved(&mut bot, &mut n, "Gamma");
    n.say(&mut bot, "/group Alpha Work");
    n.say(&mut bot, "/group Beta work");
    n.say(&mut bot, "/timezone +04:00");

    // No such group.
    assert_eq!(
        n.say(&mut bot, "/schedule group Home daily 03:00 status"),
        "No approved device is in the group Home. /group lists the groups."
    );
    let ask = n.say(&mut bot, "/schedule group WORK daily 03:00 restart");
    assert!(
        ask.starts_with(
            "Add this schedule?\nThe devices in the group Work will be restarted every day at \
             03:00 (UTC+04:00).\nThe group Work has 2 devices now: Alpha, Beta.\n\n\
             At that time open apps on these devices close without saving.\n\
             The group is read at each run"
        ),
        "{ask}"
    );
    let confirm = confirm_of(&mut bot);
    assert_eq!(confirm, "/schedule group Work daily 03:00 restart confirm");
    assert!(ask.ends_with(&confirm), "{ask}");
    assert!(bot.state.schedules.is_empty());
    let done = n.say(&mut bot, &confirm);
    assert!(
        done.starts_with(
            "Added schedule #1. The devices in the group Work will be restarted every day at \
             03:00 (UTC+04:00). The group is read at each run"
        ),
        "{done}"
    );
    let s = &bot.state.schedules[0];
    assert_eq!(
        (s.group.as_deref(), s.device),
        (Some("Work"), schedule::no_device())
    );
    // Twice is refused, in any letter case.
    assert_eq!(
        n.say(&mut bot, "/schedule group work daily 03:00 restart confirm"),
        "This schedule already exists: #1. /schedule lists the schedules."
    );
    assert!(
        n.say(&mut bot, "/schedule")
            .contains("#1: The devices in the group Work will be restarted every day")
    );
    // The Power tab of each member lists it, with the label; not of the others.
    let row = |bot: &Bot, id: DeviceId| {
        bot.app_snapshot(NOW)["d"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == id.to_string())
            .unwrap()["pl"]
            .clone()
    };
    assert_eq!(
        row(&bot, a),
        serde_json::json!([[1, 1, "03:00", "restart", "Work"]])
    );
    assert_eq!(row(&bot, b), row(&bot, a));
    assert!(row(&bot, c).is_null());

    // The group changes before the run: Gamma joins, Alpha leaves.
    n.say(&mut bot, "/group Gamma Work");
    n.say(&mut bot, "/group Alpha");
    let first = NOW + 15 * HOUR;
    let notes = bot.schedule_checks(first + MIN).unwrap();
    assert_eq!(
        notes,
        vec![(
            OWNER,
            "Scheduled (#1, 03:00 UTC+04:00), group Work:\n/restart Beta\n/restart Gamma"
                .to_owned()
        )]
    );
    let mut sent: Vec<(Op, DeviceId)> = bot
        .take_dials()
        .iter()
        .map(|d| (d.op, d.target.device_id))
        .collect();
    sent.sort_by_key(|(_, id)| bot.name(*id));
    assert_eq!(sent, vec![(Op::Restart, b), (Op::Restart, c)]);
    assert_eq!(bot.state.schedules[0].next, first + DAY);

    // It survives a restart of the bot.
    drop(bot);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.state.schedules[0].group.as_deref(), Some("Work"));

    // An empty group at run time: one note, nothing sent, the daily schedule stays.
    n.say(&mut bot, "/group Beta");
    n.say(&mut bot, "/group Gamma");
    let notes = bot.schedule_checks(first + DAY + MIN).unwrap();
    assert_eq!(
        notes,
        vec![(
            OWNER,
            "Scheduled (#1, 03:00 UTC+04:00): restart for the devices in the group Work. Not \
             sent: no approved device is in the group Work now."
                .to_owned()
        )]
    );
    assert!(bot.take_dials().is_empty());
    assert_eq!(bot.state.schedules.len(), 1);

    // Missed while the bot was down: not sent late.
    n.say(&mut bot, "/group Beta Work");
    let notes = bot
        .schedule_checks(first + 2 * DAY + MISSED_MS + MIN)
        .unwrap();
    assert_eq!(
        notes,
        vec![(
            OWNER,
            "Missed (#1, 03:00 UTC+04:00): restart for the devices in the group Work. The bot \
             was not running then, so it is not sent late. The daily schedule stays."
                .to_owned()
        )]
    );
    assert!(bot.take_dials().is_empty());

    // Cancel removes it.
    assert!(
        n.say(&mut bot, "/schedule cancel 1")
            .starts_with("Removed schedule #1.")
    );
    assert!(bot.state.schedules.is_empty());
}

#[test]
fn a_group_schedule_counts_once_and_status_asks_nothing() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "Alpha");
    approved(&mut bot, &mut n, "Beta");
    n.say(&mut bot, "/group Alpha Lab");
    n.say(&mut bot, "/group Beta Lab");
    let reply = n.say(&mut bot, "/schedule group lab 09:00 status");
    assert!(
        reply.starts_with(
            "Added schedule #1. I will ask each device in the group Lab for its status today at \
             09:00 (UTC+00:00)."
        ),
        "{reply}"
    );
    let notes = bot.schedule_checks(NOW + HOUR).unwrap();
    assert_eq!(
        notes[0].1,
        "Scheduled (#1, 09:00 UTC+00:00), group Lab:\n/status Alpha\n/status Beta"
    );
    assert_eq!(bot.take_dials().len(), 2);
    assert!(bot.state.schedules.is_empty(), "once: gone");

    // A group schedule is one of the 20.
    for i in 0..MAX_SCHEDULES - 1 {
        let at = clock(u16::try_from(i).unwrap());
        assert!(
            n.say(&mut bot, &format!("/schedule Alpha daily {at} status"))
                .starts_with("Added schedule")
        );
    }
    assert!(
        n.say(&mut bot, "/schedule group Lab daily 23:00 uptime")
            .starts_with("Added schedule #20.")
    );
    assert!(
        n.say(&mut bot, "/schedule group Lab daily 23:30 uptime")
            .starts_with("You have 20 schedules")
    );
}

#[test]
fn a_group_schedule_reads_naturally_in_azerbaijani_and_russian() {
    let (_, mut bot) = setup();
    let mut n = Next(1);
    approved(&mut bot, &mut n, "Alpha");
    approved(&mut bot, &mut n, "Beta");
    approved(&mut bot, &mut n, "Gamma");
    n.say(&mut bot, "/timezone +04:00");
    n.say(&mut bot, "/group Alpha İş");
    n.say(&mut bot, "/group Beta Работа");
    n.say(&mut bot, "/group Gamma Работа");

    bot.set_lang(Lang::Az, true).unwrap();
    let ask = n.say(&mut bot, "/schedule group İş daily 03:00 restart");
    assert!(
        ask.starts_with(
            "Bu plan əlavə edilsin?\nİş qrupundakı cihazlar hər gün 03:00-da (UTC+04:00) yenidən \
             başladılacaq.\nHazırda İş qrupunda 1 cihaz var: Alpha.\n\nO vaxt bu cihazlardakı \
             açıq proqramlar yadda saxlanmadan bağlanacaq.\n"
        ),
        "{ask}"
    );
    let confirm = confirm_of(&mut bot);
    n.say(&mut bot, &confirm);
    assert!(
        n.say(&mut bot, "/schedule").contains(
            "#1: İş qrupundakı cihazlar hər gün 03:00-da (UTC+04:00) yenidən başladılacaq."
        )
    );
    let notes = bot.schedule_checks(NOW + 15 * HOUR).unwrap();
    assert_eq!(
        notes[0].1,
        "Plan üzrə (#1, 03:00 UTC+04:00), İş qrupu:\n/restart Alpha"
    );

    bot.set_lang(Lang::Ru, true).unwrap();
    let ask = n.say(&mut bot, "/schedule group работа daily 03:00 restart");
    assert!(
        ask.starts_with(
            "Добавить это расписание?\nУстройства группы «Работа» будут перезагружаться каждый \
             день в 03:00 (UTC+04:00).\nСейчас в группе «Работа» 2 устройства: Beta, Gamma.\n"
        ),
        "{ask}"
    );
    let once = n.say(&mut bot, "/schedule group Работа 04:00 shutdown");
    assert!(
        once.contains(
            "Устройства группы «Работа» будут выключены завтра в 04:00 (UTC+04:00).\n\
             Сейчас в группе «Работа» 2 устройства: Beta, Gamma.\n\nВ это время открытые \
             программы на этих устройствах закроются без сохранения. Устройства останутся \
             выключенными, пока их не включат."
        ),
        "{once}"
    );
    let status = n.say(&mut bot, "/schedule group Работа daily 12:30 status");
    assert!(
        status.contains(
            "Я буду запрашивать состояние каждого устройства группы «Работа» каждый день в 12:30 \
             (UTC+04:00)."
        ),
        "{status}"
    );
    bot.set_lang(Lang::En, true).unwrap();
    n.say(&mut bot, "/group Gamma");
    assert!(
        n.say(&mut bot, "/schedule group Работа 04:00 shutdown")
            .contains("The group Работа has 1 device now: Beta.")
    );
}

/// The settings that the journal must keep, set on two devices.
fn set_everything(bot: &mut Bot, n: &mut Next) -> (DeviceId, DeviceId) {
    let a = approved(bot, n, "Alpha");
    let b = approved(bot, n, "Beta");
    n.say(bot, "/rename Alpha Office PC");
    n.say(bot, "/group Office PC Work");
    n.say(bot, "/group Beta Work");
    n.say(bot, "/watch Beta on");
    n.say(bot, "/alert Beta disk 15");
    n.say(bot, "/alert Beta memory 80");
    n.say(bot, "/alert Beta cpu 70");
    n.say(bot, "/alert Beta battery 25");
    n.say(bot, "/timezone +04:00");
    n.say(bot, "/schedule Beta daily 12:00 status");
    n.say(bot, "/schedule group Work daily 03:00 restart");
    let confirm = confirm_of(bot);
    n.say(bot, &confirm);
    n.say(bot, "/schedule Beta 13:00 uptime");
    n.say(bot, "/schedule cancel 3");
    (a, b)
}

fn assert_everything(bot: &Bot, a: DeviceId, b: DeviceId) {
    let name = |id| bot.state.registry.get(id).unwrap().name.clone();
    let group = |id| bot.state.registry.get(id).unwrap().group.clone();
    assert_eq!(name(a).as_deref(), Some("Office PC"));
    assert_eq!(name(b), None);
    assert_eq!(group(a).as_deref(), Some("Work"));
    assert_eq!(group(b).as_deref(), Some("Work"));
    assert!(bot.watched(b) && !bot.watched(a));
    let h = bot.health_alert(b);
    assert_eq!((h.disk_min(), h.memory_max(), h.off), (15, 80, false));
    assert_eq!((h.cpu_max(), h.battery_min()), (70, 25));
    assert_eq!(bot.time_zone(), 240);
    let plans: Vec<(u32, Option<&str>, u16, bool, u64)> = bot
        .state
        .schedules
        .iter()
        .map(|s| (s.id, s.group.as_deref(), s.at, s.daily, s.next))
        .collect();
    // 12:00 at UTC+04:00 is 08:00 UTC, the very minute of NOW: tomorrow. 03:00 is 23:00 UTC.
    assert_eq!(
        plans,
        vec![
            (1, None, 720, true, NOW + DAY),
            (2, Some("Work"), 180, true, NOW + 15 * HOUR)
        ]
    );
    assert_eq!(bot.state.schedules[0].device, b);
}

fn lose_the_state(paths: &Paths) {
    let bak = paths.state().with_extension("json.bak");
    std::fs::remove_file(paths.state()).unwrap();
    let _ = std::fs::remove_file(&bak);
    assert!(!paths.state().exists() && !bak.exists());
}

#[test]
fn a_state_rebuilt_from_the_journal_keeps_names_groups_alerts_zone_and_schedules() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    let (a, b) = set_everything(&mut bot, &mut n);
    assert_everything(&bot, a, b);
    drop(bot);

    lose_the_state(&paths);
    let mut bot = Bot::open(&paths).unwrap();
    assert_everything(&bot, a, b);

    // A run moves the schedule on, in the journal too.
    let notes = bot.schedule_checks(NOW + 15 * HOUR + MIN).unwrap();
    assert_eq!(notes.len(), 1);
    drop(bot);
    lose_the_state(&paths);
    let mut bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.state.schedules[1].next, NOW + 15 * HOUR + DAY);
    assert!(
        bot.schedule_checks(NOW + 15 * HOUR + 2 * MIN)
            .unwrap()
            .is_empty()
    );

    // Cleared settings stay cleared.
    n.say(&mut bot, "/rename Office PC");
    n.say(&mut bot, "/group Alpha");
    n.say(&mut bot, "/watch Beta off");
    n.say(&mut bot, "/alert Beta off");
    n.say(&mut bot, "/timezone 0");
    n.say(&mut bot, "/schedule cancel 1");
    drop(bot);
    lose_the_state(&paths);
    let bot = Bot::open(&paths).unwrap();
    let d = bot.state.registry.get(a).unwrap();
    assert_eq!((d.name.clone(), d.group.clone()), (None, None));
    assert!(!bot.watched(b) && bot.health_alert(b).off);
    assert_eq!(bot.time_zone(), 0);
    assert_eq!(bot.state.schedules.len(), 1);
    assert_eq!(bot.state.schedules[0].group.as_deref(), Some("Work"));
}

#[test]
fn settings_of_an_older_bot_reach_the_journal_after_the_first_poll_only() {
    let (paths, mut bot) = setup();
    let mut n = Next(1);
    // Held, as from the start until the first good poll: like a bot before 1.10.0, only the
    // state file has the settings.
    bot.hold_settings();
    let (a, b) = set_everything(&mut bot, &mut n);
    drop(bot);
    let kinds = |paths: &Paths| -> Vec<String> {
        devicemesh_store::Journal::open::<serde_json::Value>(&paths.journal())
            .unwrap()
            .1
            .iter()
            .map(|r| r["rec"].as_str().unwrap().to_owned())
            .collect()
    };
    let settings = [
        "device_named",
        "device_grouped",
        "watch_set",
        "alert_limits",
        "time_zone_set",
        "schedule_set",
        "schedule_removed",
    ];
    assert!(
        !kinds(&paths).iter().any(|k| settings.contains(&k.as_str())),
        "an older bot can still read this journal"
    );

    // The state file wins over the journal, which has none of them yet.
    let mut bot = Bot::open(&paths).unwrap();
    assert_everything(&bot, a, b);
    // The first good poll: every setting goes to the journal at once.
    bot.release_settings().unwrap();
    let after = kinds(&paths);
    for k in &settings[..6] {
        assert!(after.iter().any(|a| a == k), "{k}: {after:?}");
    }
    drop(bot);
    lose_the_state(&paths);
    let bot = Bot::open(&paths).unwrap();
    assert_everything(&bot, a, b);
}

#[test]
fn a_journal_record_of_a_newer_kind_does_not_stop_the_bot() {
    let (paths, bot) = setup();
    drop(bot);
    {
        let (mut j, _) =
            devicemesh_store::Journal::open::<serde_json::Value>(&paths.journal()).unwrap();
        j.append(&serde_json::json!({"rec": "from_a_newer_bot", "x": 1}))
            .unwrap();
        j.append(&serde_json::json!({"rec": "update", "update_id": 99}))
            .unwrap();
    }
    let bot = Bot::open(&paths).unwrap();
    assert_eq!(bot.offset(), Some(100));
    // A known kind that does not read is still damage.
    drop(bot);
    {
        let (mut j, _) =
            devicemesh_store::Journal::open::<serde_json::Value>(&paths.journal()).unwrap();
        j.append(&serde_json::json!({"rec": "update", "update_id": "x"}))
            .unwrap();
        j.append(&serde_json::json!({"rec": "update", "update_id": 100}))
            .unwrap();
    }
    assert!(Bot::open(&paths).is_err());
}
