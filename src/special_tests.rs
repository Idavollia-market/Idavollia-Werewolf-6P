//! 新角色的私密边界、技能交互和跨阶段续接。
use super::*;
use crate::state::{Role, personal};

#[test]
fn dream_is_private_and_cancels_knife_poison_and_guard_save_collision() {
    let mut g = special(json!({"extras":["guard","dreamer"],"witch_allow_double_potion":true}));
    let before = g.view("guest", ViewerAccess::Spectator);
    let target = g.view("c", ViewerAccess::Player);
    g.reject("p9", "dream", json!({"target_id":null}), "other_target");
    g.reject("p9", "dream", json!({"target_id":"p9"}), "other_target");
    let events = g.target("p9", "dream", Some("c"));
    assert_eq!(events[0].visibility, personal("p9"));
    assert_eq!(g.view("guest", ViewerAccess::Spectator), before);
    assert_eq!(g.view("c", ViewerAccess::Player), target);
    g.reject("p9", "dream", json!({"target_id":"e"}), "not_actionable");
    play_night(&mut g, Some("c"), "c");
    g.target("f", "witch_save_and_poison", Some("c"));
    assert!(g.board().dawn_deaths.is_empty());
    assert!(!g.board().poison && !g.board().antidote);
    assert_eq!(
        g.view("p9", ViewerAccess::Player).private_state["last_dream"],
        "c"
    );
}

#[test]
fn second_dream_eliminates_hunter_without_gun_and_timeout_prefers_a_new_target() {
    let mut g = special(json!({"extras":["hunter","dreamer"]}));
    play_night(&mut g, Some("p8"), "p8");
    g.witch("witch_pass");
    assert!(g.board().alive.contains("p8"));
    g.finish_speeches();
    g.vote_all(None);
    assert_ne!(g.board().fallback("p9").unwrap().payload["target_id"], "p8");
    play_night(&mut g, None, "p8");
    g.witch("witch_pass");
    assert_eq!(g.board().dawn_deaths, ["p8"]);
    assert_eq!(g.board().stage, Stage::DaySpeech);
    assert!(g.board().journal[1].shots.is_empty());
}

#[test]
fn dream_and_heartbreak_propagate_in_both_directions_at_dawn_only() {
    for (lover, knife) in [("p9", "c"), ("d", "p9")] {
        let mut g = special(
            json!({"last_words":"standard","cupid_mode":"free","victory_mode":"eliminate_all"}),
        );
        g.apply(
            "p10",
            action("cupid_link", json!({"target_ids":[lover,"c"]})),
        );
        play_night(&mut g, Some(knife), "d");
        let out = g.witch("witch_pass");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].event_type, "dawn");
        let b = g.board();
        assert_eq!(b.dawn_deaths, ["c", "d", "p9"]);
        assert_eq!(b.day.farewells, ["c", "d", "p9"]);
        assert!(b.journal[0].heartbreak.is_none());
    }
    let mut g = special(json!({"extras":["hunter","dreamer"]}));
    play_night(&mut g, Some("p8"), "d");
    g.witch("witch_pass");
    g.target("p8", "shoot", Some("p9"));
    assert!(g.board().alive.contains("d"));
}

#[test]
fn hidden_wolf_in_mixed_pair_remains_a_duel_target() {
    let mut g = special(json!({"cupid_mode":"free"}));
    g.apply("p10", action("cupid_link", json!({"target_ids":["b","c"]})));
    assert_eq!(g.board().team("b"), "lovers");
    day(&mut g);
    until(&mut g, "p8");
    g.target("p8", "knight_duel", Some("b"));
    assert_eq!(g.board().stage, Stage::Night);
    assert_eq!(g.board().journal[0].heartbreak, Some((2, 3)));
    assert!(!g.board().alive.contains("c"));
}

#[test]
fn simultaneous_special_roles_finish_on_timeouts() {
    for n in 10..=16 {
        for mode in ["slaughter_side", "eliminate_all"] {
            let cfg = json!({"victory_mode":mode,"wolf_king":true,"white_wolf_king":true,"hidden_wolf":true,
                "cupid_mode":"mixed","sheriff":true,"last_words":"all","custom_roles":true,"extras":["knight","dreamer"]});
            let mut g = Game(
                WerewolfGame
                    .init_game(roster(n, cfg), &mut Seeded(n as u64))
                    .unwrap()
                    .state,
            );
            // 空刀与全员弃票会隔夜才减员，16 人长局还要计入多轮逐席过麦。
            for _ in 0..1024 {
                let b = g.board();
                if b.stage == Stage::Finished {
                    break;
                }
                let actor = b.seats.iter().find(|s| b.must_act(&s.actor_id)).unwrap();
                g.fallback(&actor.actor_id).unwrap();
            }
            let b = g.board();
            assert_eq!(
                b.stage,
                Stage::Finished,
                "{n} {mode} round {} {:?} {:?} {:?} {:?}",
                b.round,
                b.alive,
                b.roles,
                b.lovers,
                b.night
            );
        }
    }
}

fn special(mut cfg: Value) -> Game {
    for (key, value) in [
        ("custom_roles", json!(true)),
        ("extras", json!(["knight", "dreamer"])),
        ("white_wolf_king", json!(true)),
        ("hidden_wolf", json!(true)),
    ] {
        cfg.as_object_mut().unwrap().entry(key).or_insert(value);
    }
    // 固定顺序 1 白狼王、2 隐狼、7 普通狼、8 骑士、9 摄梦人。
    Game::expanded(10, cfg)
}

fn play_night(g: &mut Game, knife: Option<&str>, dream: &str) {
    let b = g.board();
    assert_eq!(b.stage, Stage::Night);
    for id in b.living().filter(|id| b.must_act(id)) {
        match b.roles[id] {
            Role::Dreamer => {
                g.target(id, "dream", Some(dream));
            }
            Role::Seer => {
                g.target(id, "seer_check", Some("b"));
            }
            Role::Guard => {
                g.target(id, "guard", Some(dream));
            }
            _ => {
                g.target(id, "wolf_kill", knife);
            }
        }
    }
    assert_eq!(g.board().stage, Stage::NightWitch);
}

fn day(g: &mut Game) {
    play_night(g, None, "d");
    g.witch("witch_pass");
}

fn until(g: &mut Game, id: &str) {
    while g.0.phase.active_speaker_id.as_deref() != Some(id) {
        assert_eq!(g.board().stage, Stage::DaySpeech);
        g.fallback(&g.0.phase.active_speaker_id.clone().unwrap())
            .unwrap();
    }
}

#[test]
fn special_cards_preserve_counts_and_have_distinct_private_ids() {
    for option in ["white_wolf_king", "hidden_wolf"] {
        assert!(
            WerewolfGame
                .init_game(roster(8, json!({option:true})), &mut Seeded(1))
                .is_err()
        );
    }
    let g = Game::expanded(
        9,
        json!({"wolf_king":true,"white_wolf_king":true,"hidden_wolf":true}),
    );
    let b = g.board();
    assert_eq!(b.roles["a"], Role::WolfKing);
    assert_eq!(b.roles["b"], Role::WhiteWolfKing);
    assert_eq!(b.roles["p7"], Role::HiddenWolf);
    assert_eq!(b.roles.values().filter(|r| r.is_wolf()).count(), 3);
    for &r in b.roles.values() {
        assert_eq!(json!(r), r.id());
    }
    for id in ["a", "b"] {
        let other = if id == "a" { "b" } else { "a" };
        let view = g.view(id, ViewerAccess::Player);
        assert!(!json!(view).to_string().contains(b.roles[other].id()));
    }
}

#[test]
fn hidden_wolf_cannot_read_or_address_the_pack_and_seer_sees_nonwolf() {
    let mut g = special(json!({}));
    let wolf = g.view("a", ViewerAccess::Player);
    assert_eq!(wolf.private_state["wolf_teammates"], json!(["p7"]));
    let options = &wolf.allowed_actions[0].payload_schema["properties"]["target_id"]["oneOf"];
    assert_eq!(options[0]["const"], "b");
    let hidden = g.view("b", ViewerAccess::Player);
    assert!(hidden.allowed_actions.is_empty());
    assert!(hidden.private_state.get("wolf_teammates").is_none());
    let out = g.apply(
        "a",
        action("private_chat", json!({"content":"隐狼不能看到这条消息"})),
    );
    assert_eq!(
        out.events[0].visibility,
        VisibilityScope::Players {
            targets: vec!["a".into(), "p7".into()]
        }
    );
    g.target("a", "wolf_kill", Some("c"));
    assert_eq!(hidden, g.view("b", ViewerAccess::Player));
    g.reject("b", "wolf_kill", json!({"target_id":"d"}), "not_actionable");
    let result = g.target("e", "seer_check", Some("b"));
    assert_eq!(result[0].payload["is_wolf"], false);
    assert_eq!(result[0].visibility, personal("e"));
    g.target("p7", "wolf_kill", None);
    g.target("p9", "dream", Some("c"));
    g.witch("witch_pass");
    until(&mut g, "b");
    g.reject("b", "wolf_explode", json!({}), "invalid_action");
}

#[test]
fn hidden_wolf_inherits_only_the_next_knife_and_counts_for_victory() {
    let mut g = special(json!({}));
    day(&mut g);
    g.reject(
        "a",
        "white_wolf_take",
        json!({"target_id":"a"}),
        "other_target",
    );
    g.target("a", "white_wolf_take", Some("p7"));
    assert_eq!(g.board().stage, Stage::Night);
    assert!(g.board().victory().is_none());
    let hidden = g.view("b", ViewerAccess::Player);
    assert_eq!(hidden.private_state["has_knife"], true);
    assert_eq!(hidden.allowed_actions.len(), 1);
    g.reject(
        "b",
        "private_chat",
        json!({"content":"还有谁"}),
        "invalid_action",
    );
    let events = g.target("b", "wolf_kill", Some("d"));
    assert_eq!(events[0].visibility, personal("b"));
    g.target("p9", "dream", Some("c"));
    let result = g.target("e", "seer_check", Some("b"));
    assert_eq!(result[0].payload["is_wolf"], false);
    g.witch("witch_pass");
    assert_eq!(g.board().dawn_deaths, ["d"]);
    until(&mut g, "p8");
    g.target("p8", "knight_duel", Some("b"));
    assert_eq!(g.board().victory().unwrap().winning_teams, ["good"]);
}

#[test]
fn white_king_takes_hunter_and_triggers_partner_without_gun_or_duplicate_words() {
    let mut g =
        special(json!({"extras":["hunter","dreamer"],"last_words":"all","cupid_mode":"free"}));
    g.apply(
        "p10",
        action("cupid_link", json!({"target_ids":["p8","c"]})),
    );
    day(&mut g);
    g.target("a", "white_wolf_take", Some("p8"));
    let b = g.board();
    assert_eq!(b.stage, Stage::LastWords);
    assert_eq!(b.day.farewells, ["p8", "c"]);
    assert_eq!(b.journal[0].taken, Some(8));
    assert_eq!(b.journal[0].heartbreak, Some((8, 3)));
    assert!(b.journal[0].shots.is_empty());
    g.finish_speeches();
    assert_eq!(g.board().stage, Stage::Night);
    let mut off = special(json!({"wolf_explode":false}));
    day(&mut off);
    off.reject(
        "a",
        "white_wolf_take",
        json!({"target_id":"c"}),
        "invalid_action",
    );
    off.reject("a", "wolf_explode", json!({}), "invalid_action");
}

#[test]
fn white_king_cancels_campaign_and_only_white_king_can_take() {
    let mut g = special(json!({"sheriff":true}));
    day(&mut g);
    for id in g.board().living() {
        g.apply(
            id,
            action(
                if ["a", "p7", "p8"].contains(&id) {
                    "run_sheriff"
                } else {
                    "skip_sheriff"
                },
                json!({}),
            ),
        );
    }
    let mut ordinary = Game(g.0.clone());
    ordinary.fallback("a").unwrap();
    ordinary.reject(
        "p7",
        "white_wolf_take",
        json!({"target_id":"a"}),
        "invalid_action",
    );
    ordinary.fallback("p7").unwrap();
    ordinary.reject(
        "p8",
        "knight_duel",
        json!({"target_id":"a"}),
        "invalid_action",
    );
    g.target("a", "white_wolf_take", Some("p8"));
    assert!(g.board().journal[0].election.as_ref().unwrap().closed);
    assert_eq!(g.board().stage, Stage::Night);
    assert!(g.board().sheriff.is_none());
}

#[test]
fn successful_duel_is_once_per_game_and_suppresses_king_shot() {
    let mut g = special(json!({"wolf_king":true,"last_words":"all"}));
    day(&mut g);
    until(&mut g, "p8");
    g.reject(
        "p8",
        "knight_duel",
        json!({"target_id":"p8"}),
        "other_target",
    );
    g.target("p8", "knight_duel", Some("a"));
    assert_eq!(g.board().stage, Stage::LastWords);
    assert_eq!(g.board().day.farewells, ["a"]);
    assert!(g.board().journal[0].duel.as_ref().unwrap().hit);
    g.fallback("a").unwrap();
    assert_eq!(g.board().stage, Stage::Night);
    play_night(&mut g, None, "c");
    g.witch("witch_pass");
    until(&mut g, "p8");
    g.reject(
        "p8",
        "knight_duel",
        json!({"target_id":"p7"}),
        "invalid_action",
    );
    assert_eq!(
        g.view("guest", ViewerAccess::Spectator).public_state["revealed_knight"],
        "p8"
    );
}

#[test]
fn failed_duel_removes_later_partner_and_resumes_without_restarting_signup() {
    let mut g = special(json!({"sheriff":true,"cupid_mode":"free","last_words":"all"}));
    g.apply(
        "p10",
        action("cupid_link", json!({"target_ids":["p8","p10"]})),
    );
    day(&mut g);
    for id in g.board().living() {
        g.apply(
            id,
            action(
                if id == "p10" {
                    "run_sheriff"
                } else {
                    "skip_sheriff"
                },
                json!({}),
            ),
        );
    }
    g.fallback("p10").unwrap();
    until(&mut g, "p8");
    g.target("p8", "knight_duel", Some("c"));
    assert_eq!(g.board().stage, Stage::BadgeTransfer);
    g.target("p10", "transfer_badge", Some("c"));
    assert_eq!(g.board().day.farewells, ["p8", "p10"]);
    g.fallback("p8").unwrap();
    g.fallback("p10").unwrap();
    assert_eq!(g.0.phase.active_speaker_id.as_deref(), Some("p9"));
    g.fallback("p9").unwrap();
    assert_eq!(g.board().stage, Stage::Raising);
    g.finish_speeches();
    assert_eq!(g.board().stage, Stage::DayVote);
    g.vote_all(Some("b"));
    g.fallback("b").unwrap();
    let b = g.board();
    assert_eq!(b.stage, Stage::Night);
    assert_eq!(b.journal[0].duel.as_ref().unwrap().notes.len(), 3);
    assert_eq!(b.journal[0].evening.len(), 1);
    assert_eq!(b.journal[0].voting_sheriff, Some(3));
}
