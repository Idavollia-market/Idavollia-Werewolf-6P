//! 牵线权限、当前阵营、连带出局及三方胜负。
use super::*;
use crate::state::Role;

#[test]
fn timeout_pairing_and_both_victory_modes_finish_for_every_supported_count() {
    for n in 8..=16 {
        for mode in ["free", "mixed"] {
            for victory in ["slaughter_side", "eliminate_all"] {
                let cfg = json!({"cupid_mode":mode,"victory_mode":victory,"allow_wolf_empty_kill":false,
                    "last_words":"all","sheriff":true,"wolf_king":n>=9});
                let mut g = Game(
                    WerewolfGame
                        .init_game(roster(n, cfg), &mut Seeded(n as u64))
                        .unwrap()
                        .state,
                );
                let cupid = g.board().living_role(Role::Cupid).unwrap().to_owned();
                g.fallback(&cupid).unwrap();
                let board = g.board();
                let [a, b] = board.lovers.as_ref().unwrap();
                assert_ne!(a, b);
                assert!(mode == "free" || board.mixed_pair());
                for _ in 0..512 {
                    let board = g.board();
                    if board.stage == Stage::Finished {
                        break;
                    }
                    let id = board
                        .seats
                        .iter()
                        .find(|s| board.must_act(&s.actor_id))
                        .unwrap();
                    g.fallback(&id.actor_id).unwrap();
                }
                assert_eq!(g.board().stage, Stage::Finished);
            }
        }
    }
}

fn free(n: usize, mut config: Value) -> Game {
    config["cupid_mode"] = json!("free");
    Game::expanded(n, config)
}

fn link(g: &mut Game, a: &str, b: &str) -> Vec<NewEvent> {
    let board = g.board();
    let cupid = board.living_role(Role::Cupid).unwrap();
    g.apply(cupid, action("cupid_link", json!({"target_ids":[a,b]})))
        .events
}

fn night(g: &mut Game, target: Option<&str>, guard: Option<&str>) {
    let board = g.board();
    for id in board.living().filter(|id| board.must_act(id)) {
        match board.roles[id] {
            Role::Guard => {
                g.target(id, "guard", guard);
            }
            Role::Seer => {
                g.target(id, "seer_check", Some("a"));
            }
            _ => {
                g.target(id, "wolf_kill", target);
            }
        }
    }
    assert_eq!(g.board().stage, Stage::NightWitch);
}

#[test]
fn only_cupid_may_pair_and_only_participants_see_the_bond() {
    for n in [6, 7] {
        assert!(
            WerewolfGame
                .init_game(roster(n, json!({"cupid_mode":"free"})), &mut Fixed(59))
                .is_err()
        );
    }
    let mut g = free(8, json!({}));
    let before = g.view("guest", ViewerAccess::Spectator);
    assert_eq!(before.phase, "night");
    assert_eq!(before.active_speaker_id, None);
    assert!(g.view("a", ViewerAccess::Player).allowed_actions.is_empty());
    let cupid = g.view("p7", ViewerAccess::Player);
    assert_eq!(cupid.phase, "matchmaking");
    let schema = &cupid.allowed_actions[0].payload_schema["properties"]["target_ids"];
    assert_eq!(schema["minItems"], 2);
    assert_eq!(schema["maxItems"], 2);
    assert_eq!(schema["uniqueItems"], true);
    assert_eq!(schema["items"]["oneOf"].as_array().unwrap().len(), 8);
    assert_eq!(scene(&cupid).2.len(), 1);
    g.reject("a", "cupid_random", json!({}), "not_actionable");
    for ids in [
        json!(["a"]),
        json!(["a", "a"]),
        json!(["a", "x"]),
        json!([null, "b"]),
        json!(["a", "b", "c"]),
    ] {
        g.reject(
            "p7",
            "cupid_link",
            json!({"target_ids":ids}),
            "invalid_pair",
        );
    }
    let stale = g.viewer("a", ViewerAccess::Player);
    let events = link(&mut g, "c", "a");
    assert_eq!(events.len(), 3);
    for (event, id) in events.iter().zip(["a", "c", "p7"]) {
        assert_eq!(event.visibility, crate::state::personal(id));
        assert!(event.payload.get("role_id").is_none());
        assert_eq!(g.0.identities[id].team_id.as_deref(), Some("lovers"));
        assert_eq!(
            g.view(id, ViewerAccess::Player).private_state["bond"],
            event.payload
        );
    }
    assert_eq!(before, g.view("guest", ViewerAccess::Spectator));
    assert_eq!(g.board().private_state(&stale), json!({}));
    assert_eq!(
        g.view("gm", ViewerAccess::GameMaster).private_state["lovers"],
        json!(["a", "c"])
    );
    g.reject("p7", "cupid_random", json!({}), "not_actionable");
    g.apply(
        "a",
        action("private_chat", json!({"content":"今晚讨论一下"})),
    );
    let other = g.view("b", ViewerAccess::Player);
    assert_eq!(other.private_state["dialogue_history"][0]["actor_id"], "a");
    assert!(other.private_state.get("bond").is_none());
    assert!(
        g.view("c", ViewerAccess::Player)
            .private_state
            .get("dialogue_history")
            .is_none()
    );
    g.target("e", "seer_check", Some("a"));
    assert_eq!(
        g.view("e", ViewerAccess::Player).private_state["seer_checks"]["a"]["is_wolf"],
        true
    );
}

#[test]
fn guaranteed_pair_uses_one_choice_and_allows_cupid_to_join() {
    for id in ["a", "b", "c", "d", "e", "f", "p7", "p8"] {
        let mut g = Game::expanded(8, json!({"cupid_mode":"mixed"}));
        g.reject(
            "p7",
            "cupid_link",
            json!({"target_ids":["a","c"]}),
            "invalid_payload",
        );
        g.reject(
            "p7",
            "cupid_link",
            json!({"target_id":null}),
            "invalid_pair",
        );
        g.target("p7", "cupid_link", Some(id));
        let mut b = g.board();
        assert!(b.partner(id).is_some() && b.mixed_pair());
        assert_eq!(b.team("p7"), "lovers");
        if id == "p7" {
            b.alive = b.lovers.clone().unwrap().into_iter().collect();
            assert_eq!(b.victory().unwrap().winner_ids.len(), 2);
        }
    }
}

#[test]
fn mixed_pair_blocks_both_original_victories_then_wins_even_if_cupid_died() {
    let mut g = free(8, json!({}));
    link(&mut g, "a", "c");
    let mut b = g.board();
    for remaining in [["a", "c", "b"], ["a", "c", "e"]] {
        b.alive = remaining.map(String::from).into_iter().collect();
        assert!(b.victory().is_none());
    }
    // 通过正常投刀和放逐清除其余阵营，验证终局公开数据。
    for (knife, exile) in [("p7", "b"), ("d", "p8"), ("e", "f")] {
        night(&mut g, Some(knife), None);
        g.witch("witch_pass");
        g.finish_speeches();
        g.vote_all(Some(exile));
    }
    let b = g.board();
    assert_eq!(b.stage, Stage::Finished);
    let v = b.victory().unwrap();
    assert_eq!(v.winning_teams, ["lovers"]);
    assert_eq!(v.winner_ids, ["a", "c", "p7"]);
    let public = g.view("guest", ViewerAccess::Spectator).public_state;
    assert_eq!(public["revealed_lovers"], json!(["a", "c"]));
    assert_eq!(public["revealed_teams"]["a"], "lovers");
}

#[test]
fn third_party_never_shares_an_original_team_win() {
    let mut g = free(8, json!({}));
    link(&mut g, "a", "c");
    let mut b = g.board();
    b.alive = ["p7", "b", "d"].map(String::from).into_iter().collect();
    assert_eq!(b.victory().unwrap().winner_ids, ["b"]);
    b.alive.remove("b");
    assert_eq!(b.victory().unwrap().winner_ids, ["d", "e", "f", "p8"]);
}

#[test]
fn same_side_pair_preserves_teams_and_dawn_does_not_disclose_causes() {
    let mut g = free(8, json!({"last_words":"standard"}));
    link(&mut g, "c", "d");
    assert!(!g.board().mixed_pair());
    assert_eq!(g.board().team("p7"), "good");
    assert!(
        g.view("c", ViewerAccess::Player).private_state["bond"]
            .get("cupid_id")
            .is_none()
    );
    night(&mut g, Some("d"), None);
    let events = g.target("f", "witch_poison", Some("c"));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, "dawn");
    assert_eq!(g.board().dawn_deaths, ["c", "d"]);
    assert!(g.board().journal[0].heartbreak.is_none());
    assert_eq!(g.board().day.farewells, ["c", "d"]);
    let mut wolves = free(8, json!({}));
    link(&mut wolves, "a", "b");
    night(&mut wolves, Some("a"), None);
    wolves.witch("witch_pass");
    assert_eq!(wolves.board().dawn_deaths, ["a", "b"]);
    assert_eq!(wolves.board().victory().unwrap().winning_teams, ["good"]);
}

#[test]
fn protected_hunter_dies_from_bond_without_a_shot_but_direct_kill_can_fire() {
    for guard in [Some("p8"), None] {
        let mut g = free(11, json!({"last_words":"standard"}));
        link(&mut g, "p8", "c");
        night(&mut g, Some("p8"), guard);
        g.target("f", "witch_poison", Some("c"));
        assert_eq!(g.board().dawn_deaths, ["c", "p8"]);
        if guard.is_some() {
            assert_eq!(g.board().stage, Stage::LastWords);
        } else {
            assert_eq!(g.board().stage, Stage::Shoot);
            g.reject("p8", "shoot", json!({"target_id":"c"}), "invalid_target");
            g.target("p8", "shoot", None);
        }
        assert_eq!(g.board().day.farewells, ["c", "p8"]);
    }
}

#[test]
fn shot_takes_both_lovers_without_triggering_a_heartbroken_wolf_king() {
    let mut g = free(9, json!({"wolf_king":true,"last_words":"all"}));
    link(&mut g, "a", "c");
    night(&mut g, Some("p8"), None);
    g.witch("witch_pass");
    g.target("p8", "shoot", Some("c"));
    let b = g.board();
    assert_eq!(b.journal[0].heartbreak, Some((3, 1)));
    assert_eq!(b.stage, Stage::LastWords);
    assert_eq!(b.day.farewells, ["p8", "c", "a"]);
}

#[test]
fn explosion_ends_day_after_partner_transfers_badge_and_says_goodbye() {
    let mut g = free(8, json!({"sheriff":true,"last_words":"all"}));
    link(&mut g, "a", "c");
    night(&mut g, None, None);
    g.witch("witch_pass");
    for id in g.board().living() {
        g.apply(
            id,
            action(
                if id == "c" {
                    "run_sheriff"
                } else {
                    "skip_sheriff"
                },
                json!({}),
            ),
        );
    }
    g.fallback("c").unwrap();
    while g.board().active_speaker().unwrap() != "a" {
        let id = g.0.phase.active_speaker_id.clone().unwrap();
        g.fallback(&id).unwrap();
    }
    g.apply("a", action("wolf_explode", json!({})));
    assert_eq!(g.board().stage, Stage::BadgeTransfer);
    g.target("c", "transfer_badge", Some("d"));
    assert_eq!(g.board().day.farewells, ["c"]);
    g.fallback("c").unwrap();
    let b = g.board();
    assert_eq!(b.stage, Stage::Night);
    assert_eq!(b.round, 2);
    assert_eq!(b.sheriff.as_deref(), Some("d"));
    assert_eq!(b.journal[0].heartbreak, Some((1, 3)));
    assert_eq!(b.journal[0].evening.len(), 2);
}

#[test]
fn idiot_reveal_does_not_break_the_bond_exile_does() {
    let mut g = free(
        9,
        json!({"custom_roles":true,"extras":["idiot"],"last_words":"standard"}),
    );
    link(&mut g, "p8", "d");
    for target in ["p8", "d"] {
        night(&mut g, None, None);
        g.witch("witch_pass");
        g.finish_speeches();
        g.vote_all(Some(target));
        if target == "p8" {
            assert!(g.board().alive.contains("p8") && g.board().alive.contains("d"));
        }
    }
    assert!(!g.board().alive.contains("p8"));
    assert_eq!(g.board().day.farewells, ["d"]);
    assert_eq!(g.board().journal[1].heartbreak, Some((4, 8)));
}
