//! 通过实际 ABI 串联竞选、放逐、开枪、遗言与自爆。
use super::*;

impl Game {
    pub(super) fn choose(&mut self, actor: &str, kind: &str) -> ApplyActionOutput {
        let view = self.view(actor, ViewerAccess::Player);
        assert!(view.allowed_actions.iter().any(|a| a.action_type == kind));
        self.apply(actor, action(kind, json!({})))
    }

    pub(super) fn signup(&mut self, nominees: &[&str]) {
        assert_eq!(self.board().stage, Stage::SheriffSignup);
        for id in self.board().living() {
            self.choose(
                id,
                if nominees.contains(&id) {
                    "run_sheriff"
                } else {
                    "skip_sheriff"
                },
            );
        }
    }

    pub(super) fn observer(&self) -> ProjectedView {
        self.view("observer", ViewerAccess::Spectator)
    }
}

fn morning() -> Game {
    let mut input = request(json!({}));
    input.config = json!({});
    let mut game = Game(WerewolfGame.init_game(input, &mut Fixed(59)).unwrap().state);
    game.night(None, None);
    game.witch("witch_pass");
    game
}

#[test]
fn nominations_withdrawals_and_votes_are_sealed_until_complete() {
    let mut game = morning();
    let before = game.observer();
    assert!(game.choose("a", "run_sheriff").events.is_empty());
    assert_eq!(game.observer(), before);
    assert_eq!(
        game.view("a", ViewerAccess::Player).private_state["own_declaration"],
        true
    );
    game.reject("a", "skip_sheriff", json!({}), "not_actionable");
    for id in ["b", "c", "d", "e", "f"] {
        game.choose(
            id,
            if id == "b" || id == "e" {
                "run_sheriff"
            } else {
                "skip_sheriff"
            },
        );
    }
    assert_eq!(
        game.observer().public_state["sheriff_candidates"],
        json!(["a", "b", "e"])
    );
    game.finish_speeches();
    let before = game.observer();
    game.choose("b", "withdraw_sheriff");
    assert_eq!(game.observer(), before);
    game.choose("e", "stay_sheriff");
    game.choose("a", "stay_sheriff");
    assert_eq!(game.board().stage, Stage::SheriffVote);
    game.reject(
        "a",
        "sheriff_vote",
        json!({"target_id":"e"}),
        "not_actionable",
    );
    game.reject(
        "c",
        "sheriff_vote",
        json!({"target_id":"b"}),
        "not_candidate",
    );
    let before = game.observer();
    game.target("b", "sheriff_vote", Some("e"));
    assert_eq!(game.observer(), before);
    assert_eq!(
        game.view("b", ViewerAccess::Player).private_state["own_ballot"],
        "e"
    );
    assert!(
        game.view("a", ViewerAccess::Player)
            .private_state
            .get("own_ballot")
            .is_none()
    );
    for (id, to) in [("c", "a"), ("d", "a"), ("f", "e")] {
        game.target(id, "sheriff_vote", Some(to));
    }
    assert_eq!(game.observer().public_state["sheriff_runoff"], true);
    game.finish_speeches();
    let mut tie = Game(game.0.clone());
    for (id, to) in [("b", "a"), ("c", "a"), ("d", "e"), ("f", "e")] {
        tie.target(id, "sheriff_vote", Some(to));
        game.target(id, "sheriff_vote", Some("e"));
    }
    assert_eq!(tie.board().stage, Stage::DaySpeech);
    assert!(tie.board().sheriff.is_none());
    assert_eq!(game.observer().public_state["sheriff_id"], "e");
    assert_eq!(
        game.observer().public_state["journal"][0]["election"]["votes"],
        json!([[null, 5, 1, 1, null, 5], [null, 5, 5, 5, null, 5]])
    );
    game.choose("e", "counterclockwise");
    assert_eq!(
        game.board().day.speaker_order,
        ["d", "c", "b", "a", "f", "e"]
    );
}

#[test]
fn election_handles_zero_one_all_candidates_and_abstention() {
    let mut none = morning();
    none.signup(&[]);
    assert_eq!(none.board().stage, Stage::DaySpeech);
    let mut all = morning();
    all.signup(&IDS);
    all.finish_speeches();
    for id in IDS {
        all.fallback(id).unwrap();
    }
    assert_eq!(all.board().stage, Stage::DaySpeech);
    let mut game = morning();
    game.signup(&["c", "e"]);
    game.finish_speeches();
    game.choose("c", "stay_sheriff");
    let mut abstain = Game(game.0.clone());
    abstain.choose("e", "stay_sheriff");
    for id in ["a", "b", "d", "f"] {
        abstain.fallback(id).unwrap();
    }
    assert_eq!(abstain.board().stage, Stage::DaySpeech);
    game.choose("e", "withdraw_sheriff");
    assert_eq!(game.board().sheriff.as_deref(), Some("c"));
    game.fallback("c").unwrap();
    assert_eq!(
        game.board().day.speaker_order,
        ["d", "e", "f", "a", "b", "c"]
    );
}

#[test]
fn half_vote_breaks_ties_in_both_exile_and_pk() {
    let mut game = morning();
    game.signup(&["e"]);
    game.finish_speeches();
    let mut pk = Game(game.0.clone());
    game.votes(&[
        ("a", Some("c")),
        ("b", None),
        ("c", None),
        ("d", None),
        ("e", Some("a")),
        ("f", None),
    ]);
    assert_eq!(game.board().day.exiled.as_deref(), Some("a"));
    assert_eq!(game.board().stage, Stage::LastWords);
    game.choose("a", "skip_last_words");
    assert_eq!(game.board().stage, Stage::Night);
    assert_eq!(
        game.observer().public_state["journal"][0]["voting_sheriff"],
        5
    );
    pk.votes(&[
        ("a", Some("c")),
        ("b", Some("a")),
        ("c", None),
        ("d", None),
        ("e", None),
        ("f", None),
    ]);
    pk.finish_speeches();
    assert_eq!(pk.board().stage, Stage::DayPkVote);
    pk.votes(&[("b", Some("c")), ("d", None), ("e", Some("a")), ("f", None)]);
    assert_eq!(pk.board().day.exiled.as_deref(), Some("a"));
}

#[test]
fn first_night_farewells_follow_seats_and_later_night_skips_them() {
    let mut game = Game::new(json!({"sheriff":true,"last_words":"standard"}));
    game.night(Some("e"), Some("e"));
    game.target("f", "witch_poison", Some("a"));
    assert_eq!(game.0.phase.active_speaker_id.as_deref(), Some("a"));
    assert!(game.observer().allowed_actions.is_empty());
    game.reject(
        "e",
        "last_words",
        json!({"content":"插话"}),
        "not_actionable",
    );
    game.reject("a", "last_words", json!({"content":"  "}), "invalid_speech");
    game.reject(
        "a",
        "last_words",
        json!({"content":"字".repeat(257)}),
        "invalid_speech",
    );
    game.reject("a", "wolf_explode", json!({}), "invalid_action");
    let out = game.apply("a", action("last_words", json!({"content":"留意票型"})));
    assert!(out.reenter_phase);
    assert_eq!(out.events.len(), 1);
    assert_eq!(out.events[0].visibility, VisibilityScope::Public);
    assert_eq!(
        game.observer().public_state["journal"][0]["morning"][0]["text"],
        "留意票型"
    );
    game.reject(
        "a",
        "last_words",
        json!({"content":"第二条"}),
        "not_actionable",
    );
    game.fallback("e").unwrap();
    game.signup(&["c"]);
    game.finish_speeches();
    game.vote_all(None);
    game.target("b", "wolf_kill", Some("c"));
    game.witch("witch_pass");
    assert_eq!(game.board().stage, Stage::BadgeTransfer);
    game.reject(
        "c",
        "transfer_badge",
        json!({"target_id":"a"}),
        "invalid_target",
    );
    game.target("c", "transfer_badge", Some("d"));
    assert_eq!(game.board().stage, Stage::SheriffOrder);
    assert_eq!(game.0.phase.active_speaker_id.as_deref(), Some("d"));
}

#[test]
fn shot_chain_precedes_badge_and_last_words_and_cannot_revive_a_dead_candidate() {
    let mut game = Game::expanded(
        9,
        json!({"wolf_king":true,"last_words":"all","sheriff":true}),
    );
    game.night(None, None);
    game.target("p7", "wolf_kill", None);
    game.witch("witch_pass");
    game.signup(&["p8"]);
    game.finish_speeches();
    game.vote_all(Some("p8"));
    game.target("p8", "shoot", Some("a"));
    game.target("a", "shoot", Some("e"));
    assert_eq!(game.board().stage, Stage::BadgeTransfer);
    game.reject(
        "p8",
        "transfer_badge",
        json!({"target_id":"e"}),
        "invalid_target",
    );
    game.fallback("p8").unwrap();
    assert!(game.board().sheriff.is_none());
    for id in ["p8", "a", "e"] {
        assert_eq!(game.0.phase.active_speaker_id.as_deref(), Some(id));
        game.choose(id, "skip_last_words");
    }
    assert_eq!(game.board().stage, Stage::Night);
    assert_eq!(game.board().round, 2);
}

#[test]
fn exploding_interrupts_campaign_or_pk_without_shots_and_checks_victory() {
    let mut game = Game::expanded(
        9,
        json!({"wolf_king":true,"last_words":"all","sheriff":true}),
    );
    game.night(None, None);
    game.target("p7", "wolf_kill", None);
    game.witch("witch_pass");
    game.signup(&["a", "e"]);
    game.reject("b", "wolf_explode", json!({}), "not_actionable");
    game.reject(
        "a",
        "wolf_explode",
        json!({"target_id":"b"}),
        "invalid_payload",
    );
    let out = game.choose("a", "wolf_explode");
    assert!(out.events.iter().any(|e| e.event_type == "wolf_exploded"));
    assert_eq!(game.board().stage, Stage::Night);
    let log = &game.observer().public_state["journal"][0];
    assert_eq!(log["exploded"], 1);
    assert_eq!(log["election"]["closed"], true);
    assert_eq!(log["evening"], json!([]));
    let mut pk = morning();
    pk.signup(&["a"]);
    pk.finish_speeches();
    pk.votes(&[
        ("a", None),
        ("b", Some("a")),
        ("c", Some("d")),
        ("d", None),
        ("e", None),
        ("f", None),
    ]);
    assert_eq!(pk.board().stage, Stage::DayPkSpeech);
    pk.choose("a", "wolf_explode");
    assert_eq!(pk.board().stage, Stage::Night);
    assert!(pk.board().sheriff.is_none());
    assert!(pk.board().day.exiled.is_none());
    pk.target("b", "wolf_kill", None);
    pk.target("e", "seer_check", Some("b"));
    pk.witch("witch_pass");
    let last = pk.view("b", ViewerAccess::Player);
    assert!(
        last.allowed_actions
            .iter()
            .any(|a| a.label.contains("最后一狼"))
    );
    assert!(!json!(pk.observer()).to_string().contains("最后一狼"));
    pk.choose("b", "wolf_explode");
    assert_eq!(pk.board().stage, Stage::Finished);
    assert_eq!(pk.board().victory().unwrap().winning_teams, ["good"]);
}

#[test]
fn disabled_explosion_and_revealed_idiot_sheriff() {
    let mut game = Game::expanded(
        7,
        json!({"custom_roles":true,"extras":["idiot"],"sheriff":true,"wolf_explode":false}),
    );
    game.night(None, None);
    game.witch("witch_pass");
    game.signup(&["p7"]);
    game.choose("p7", "clockwise");
    game.reject("a", "wolf_explode", json!({}), "invalid_action");
    assert!(
        !game
            .view("a", ViewerAccess::Player)
            .allowed_actions
            .iter()
            .any(|a| a.action_type == "wolf_explode")
    );
    game.finish_speeches();
    game.vote_all(Some("p7"));
    assert!(game.board().sheriff.is_none());
    assert!(game.board().alive.contains("p7"));
    assert_eq!(game.board().stage, Stage::Night);
    let mut ordinary = morning();
    ordinary.signup(&["b"]);
    ordinary.choose("b", "clockwise");
    ordinary.reject("c", "wolf_explode", json!({}), "invalid_action");
}

#[test]
fn campaign_speech_and_pass_are_distinct_and_do_not_force_an_explosion() {
    let mut game = morning();
    game.signup(&["a", "d"]);
    let result = game.apply(
        "a",
        action("speak", json!({"content":"我想听另一位候选人的解释。"})),
    );
    assert!(result.reenter_phase);
    assert_eq!(result.events[0].payload["phase"], "sheriff_speech");
    let pass = game.choose("d", "pass_speech");
    assert_eq!(pass.events[0].event_type, "speech_passed");
    assert_eq!(game.board().day.speeches.len(), 1);
    assert_eq!(game.board().stage, Stage::SheriffWithdraw);
    game.reject("a", "wolf_explode", json!({}), "invalid_action");
}
