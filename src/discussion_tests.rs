//! 走完整 ABI，覆盖发言权、议事额度、密封回执以及技能中断。
use super::*;

fn daylight(n: usize, config: Value) -> Game {
    let mut g = Game::expanded(n, config);
    g.night(None, None);
    g.witch("witch_pass");
    g
}

impl Game {
    fn through_floor(&mut self, stage: Stage) {
        assert_eq!(self.board().stage, stage);
        while self.board().stage == stage {
            self.fallback(&self.0.phase.active_speaker_id.clone().unwrap())
                .unwrap();
        }
    }
    fn hands(&mut self, raised: &[&str]) {
        let b = self.board();
        assert_eq!(b.stage, Stage::Raising);
        for id in b.living().filter(|id| b.must_act(id)) {
            if raised.contains(&id) {
                self.choose(id, "raise_hand");
            } else {
                self.fallback(id).unwrap();
            }
        }
    }
    fn ask(&mut self, actor: &str, target: &str) {
        self.apply(
            actor,
            action(
                "challenge",
                json!({"target_id":target,"content":"你为何改票？"}),
            ),
        );
        assert_eq!(self.board().stage, Stage::Reply);
        assert_eq!(self.0.phase.active_speaker_id.as_deref(), Some(target));
    }
    fn say(&mut self, actor: &str, len: usize) {
        self.apply(actor, action("speak", json!({"content":"答".repeat(len)})));
    }
    fn own(&self, actor: &str) -> Value {
        self.view(actor, ViewerAccess::Player).private_state["discussion"].clone()
    }
}

#[test]
fn reply_cannot_interrupt_again_and_preserves_the_normal_turn() {
    let mut g = daylight(6, json!({}));
    g.reject(
        "a",
        "challenge",
        json!({"target_id":"a","content":"?"}),
        "invalid_challenge",
    );
    g.reject(
        "a",
        "challenge",
        json!({"target_id":"b","content":"问".repeat(301)}),
        "invalid_speech",
    );
    g.ask("a", "b");
    let view = g.observer();
    assert_eq!(view.public_state["discussion"]["asker"], "a");
    assert_eq!(
        view.public_state["discussion"]["queue"],
        json!(["b", "c", "d", "e", "f"])
    );
    assert_eq!(
        view.public_state["dialogue_history"][0]["content"],
        "【质询2号】你为何改票？"
    );
    assert_eq!(g.view("b", ViewerAccess::Player).allowed_actions.len(), 2);
    g.reject("b", "wolf_explode", json!({}), "invalid_action");
    g.reject(
        "b",
        "challenge",
        json!({"target_id":"a","content":"?"}),
        "invalid_action",
    );
    g.reject(
        "b",
        "speak",
        json!({"content":"答".repeat(201)}),
        "invalid_speech",
    );
    g.say("b", 200);
    assert_eq!(g.board().day.discussion.remaining, 8);
    assert_eq!(g.own("a")["questions"], 1);
    assert_eq!(g.own("b")["replies"], 1);
    g.ask("b", "a");
    g.fallback("a").unwrap();
    assert_eq!(g.own("a")["replies"], 2);
    assert_eq!(g.board().day.discussion.remaining, 8);
    g.say("c", 300);
    g.through_floor(Stage::DaySpeech);
    g.hands(&["c"]);
    assert_eq!(g.board().stage, Stage::DayVote);
}

#[test]
fn sealed_hands_rotate_from_last_reply_and_finish_still_allows_answers() {
    let mut g = daylight(6, json!({}));
    g.ask("a", "c");
    g.say("c", 1);
    g.through_floor(Stage::DaySpeech);
    let before = g.observer();
    let teammate = g.view("b", ViewerAccess::Player);
    let receipt = g.choose("a", "raise_hand");
    assert_eq!(
        receipt.events[0].visibility,
        VisibilityScope::Players {
            targets: vec!["a".into()]
        }
    );
    assert_eq!(g.own("a")["choice"], "raise");
    g.reject("a", "decline_hand", json!({}), "not_actionable");
    g.choose("e", "finish_discussion");
    g.choose("d", "raise_hand");
    assert_eq!(g.observer(), before);
    assert_eq!(g.view("b", ViewerAccess::Player), teammate);
    g.hands(&["f"]);
    assert_eq!(g.board().day.speaker_order, ["d", "f", "a"]);
    g.ask("d", "f");
    g.say("f", 1);
    assert_eq!(g.0.phase.active_speaker_id.as_deref(), Some("a"));
    g.ask("a", "e");
    g.say("e", 1);
    assert_eq!(g.own("a")["questions"], 0);
    g.say("f", 250);
    assert_eq!(g.board().day.discussion.remaining, 3);
    assert_eq!(g.own("e")["hands_left"], 0);
    g.reject("e", "raise_hand", json!({}), "not_actionable");
    g.hands(&["a", "b"]);
    g.reject(
        "a",
        "challenge",
        json!({"target_id":"b","content":"?"}),
        "invalid_challenge",
    );
    g.say("a", 2);
    g.ask("b", "e");
    g.say("e", 1);
    assert_eq!(g.board().stage, Stage::DayVote);
}

#[test]
fn deep_and_standard_cap_rounds_and_charge_only_spoken_turns() {
    for (mode, rounds, budget) in [("standard", 2, 11), ("deep", 3, 18)] {
        let mut g = daylight(7, json!({"discussion_mode":mode}));
        assert_eq!(g.board().day.discussion.remaining, budget);
        g.through_floor(Stage::DaySpeech);
        for i in 1..=rounds {
            assert_eq!(g.board().day.discussion.round, i);
            g.hands(&["a", "b"]);
            assert_eq!(g.board().day.speaker_order, ["a", "b"]);
            g.through_floor(Stage::Debate);
        }
        assert_eq!(g.board().stage, Stage::DayVote);
    }
    let mut g = daylight(6, json!({}));
    for (actor, target) in [
        ("a", "b"),
        ("b", "a"),
        ("c", "a"),
        ("d", "e"),
        ("e", "d"),
        ("f", "d"),
    ] {
        g.ask(actor, target);
        g.say(target, 1);
    }
    g.hands(&IDS);
    g.reject(
        "e",
        "speak",
        json!({"content":"字".repeat(251)}),
        "invalid_speech",
    );
    g.reject(
        "e",
        "challenge",
        json!({"target_id":"a","content":"?"}),
        "invalid_challenge",
    );
    g.apply(
        "e",
        action(
            "challenge",
            json!({"target_id":"c","content":"问".repeat(300)}),
        ),
    );
    g.say("c", 1);
    assert_eq!(g.board().day.discussion.remaining, 1);
    g.reject(
        "f",
        "challenge",
        json!({"target_id":"e","content":"?"}),
        "invalid_challenge",
    );
    g.say("f", 1);
    assert_eq!(g.board().stage, Stage::DayVote);
}

#[test]
fn sheriff_closes_reverse_debate_with_a_nonbinding_recommendation() {
    let mut g = daylight(6, json!({"sheriff":true}));
    g.signup(&["e"]);
    g.choose("e", "counterclockwise");
    g.say("d", 2);
    g.through_floor(Stage::DaySpeech);
    g.hands(&["d", "e", "a"]);
    assert_eq!(g.board().day.speaker_order, ["a", "e", "d"]);
    g.through_floor(Stage::Debate);
    g.hands(&[]);
    assert_eq!(g.board().stage, Stage::SheriffSummary);
    let mut summary = Game(g.0.clone());
    summary.say("e", 300);
    assert_eq!(summary.board().stage, Stage::DayVote);
    assert_eq!(summary.board().journal[0].recommendation, None);
    g.reject(
        "e",
        "recommend",
        json!({"target_id":"b","content":" "}),
        "invalid_speech",
    );
    g.apply(
        "e",
        action("recommend", json!({"target_id":"b","content":"发言矛盾"})),
    );
    let view = g.observer();
    assert_eq!(
        view.public_state["journal"][0]["recommendation"],
        json!([5, 2])
    );
    assert!(
        scene(&view)
            .0
            .iter()
            .any(|seat| seat.actor_id == "b" && seat.badges.iter().any(|b| b.label == "警长归票"))
    );
    g.vote_all(Some("a"));
    assert_eq!(g.board().journal[0].exiled, Some(1));
}

#[test]
fn campaign_limits_carry_into_runoff_but_each_exile_pk_starts_fresh() {
    let mut g = daylight(6, json!({"sheriff":true,"max_pk_rounds":2}));
    g.signup(&["a", "b"]);
    g.reject(
        "a",
        "challenge",
        json!({"target_id":"c","content":"?"}),
        "invalid_challenge",
    );
    g.ask("a", "b");
    g.say("b", 1);
    g.choose("b", "pass_speech");
    for id in ["a", "b"] {
        g.choose(id, "stay_sheriff");
    }
    for i in 0..2 {
        for (actor, target) in [("c", "a"), ("d", "b"), ("e", "b"), ("f", "a")] {
            g.target(actor, "sheriff_vote", Some(target));
        }
        if i == 0 {
            g.reject(
                "a",
                "challenge",
                json!({"target_id":"b","content":"?"}),
                "invalid_challenge",
            );
            g.through_floor(Stage::SheriffSpeech);
        }
    }
    assert_eq!(g.own("a")["questions"], 2);
    g.ask("a", "b");
    g.say("b", 1);
    g.finish_speeches();
    for i in 1..=2 {
        if i == 1 {
            g.target("a", "vote", None);
            g.target("b", "vote", None);
        }
        for (actor, target) in [("c", "a"), ("d", "b"), ("e", "b"), ("f", "a")] {
            g.target(actor, "vote", Some(target));
        }
        assert_eq!(g.own("a")["questions"], 1);
        g.reject(
            "a",
            "challenge",
            json!({"target_id":"e","content":"?"}),
            "invalid_challenge",
        );
        g.ask("a", "b");
        g.say("b", 1);
        g.say("b", 250);
        assert_eq!(g.board().stage, Stage::DayPkVote);
    }
    g.vote_all(None);
    assert_eq!(g.board().stage, Stage::Night);
}

#[test]
fn knight_failure_during_debate_resumes_queue_after_badge_and_last_words() {
    let mut g = daylight(
        7,
        json!({"custom_roles":true,"extras":["knight"],"last_words":"all","sheriff":true}),
    );
    g.signup(&["p7"]);
    g.choose("p7", "clockwise");
    g.ask("a", "p7");
    g.reject(
        "p7",
        "knight_duel",
        json!({"target_id":"a"}),
        "invalid_action",
    );
    g.choose("p7", "pass_speech");
    g.through_floor(Stage::DaySpeech);
    g.reject(
        "p7",
        "knight_duel",
        json!({"target_id":"a"}),
        "invalid_action",
    );
    g.hands(&["a", "p7", "c"]);
    g.say("c", 1);
    let mut hit = Game(g.0.clone());
    hit.target("p7", "knight_duel", Some("a"));
    hit.fallback("a").unwrap();
    assert_eq!(hit.board().stage, Stage::Night);
    g.target("p7", "knight_duel", Some("c"));
    g.target("p7", "transfer_badge", Some("d"));
    g.fallback("p7").unwrap();
    assert_eq!(g.board().stage, Stage::Debate);
    assert_eq!(g.board().day.discussion.remaining, 10);
    assert_eq!(g.own("a")["questions"], 1);
    g.say("a", 1);
    g.hands(&[]);
    assert_eq!(g.board().stage, Stage::SheriffSummary);
    g.choose("d", "pass_speech");
    assert_eq!(g.board().stage, Stage::DayVote);
}

#[test]
fn explosions_end_debate_or_sheriff_summary_but_cannot_interrupt_sealed_hands() {
    let mut g = Game::expanded(10, json!({"white_wolf_king":true,"sheriff":true}));
    for id in ["a", "b", "p7", "e"] {
        g.fallback(id).unwrap();
    }
    g.witch("witch_pass");
    g.signup(&["a"]);
    g.choose("a", "clockwise");
    g.through_floor(Stage::DaySpeech);
    g.reject("a", "wolf_explode", json!({}), "invalid_action");
    let mut summary = Game(g.0.clone());
    summary.hands(&[]);
    summary.choose("a", "wolf_explode");
    assert_eq!(summary.board().stage, Stage::Night);
    assert_eq!(summary.board().sheriff, None);
    g.hands(&["a"]);
    g.target("a", "white_wolf_take", Some("d"));
    assert_eq!(g.board().stage, Stage::Night);
    assert_eq!(g.board().journal[0].taken, Some(4));
    assert!(g.board().journal[0].votes.is_empty());
}

#[test]
fn revealed_idiot_can_answer_and_raise_but_cannot_be_recommended() {
    let mut g = daylight(
        7,
        json!({"custom_roles":true,"extras":["idiot"],"sheriff":true}),
    );
    g.signup(&["a"]);
    g.choose("a", "clockwise");
    g.finish_speeches();
    g.vote_all(Some("p7"));
    g.night(None, None);
    g.witch("witch_pass");
    g.choose("a", "clockwise");
    g.ask("b", "p7");
    g.say("p7", 1);
    g.through_floor(Stage::DaySpeech);
    g.hands(&["p7", "c"]);
    g.say("c", 1);
    g.say("p7", 1);
    g.hands(&[]);
    g.reject(
        "a",
        "recommend",
        json!({"target_id":"p7","content":"?"}),
        "invalid_recommendation",
    );
    g.choose("a", "pass_speech");
    assert!(!g.board().must_act("p7"));
}

#[test]
fn sixteen_players_can_use_the_entire_deep_budget() {
    let mut g = Game::expanded(16, json!({"discussion_mode":"deep","max_pk_rounds":2}));
    let b = g.board();
    for id in b.living().filter(|id| b.must_act(id)) {
        g.fallback(id).unwrap();
    }
    g.witch("witch_pass");
    let ids = g.board().day.speaker_order;
    assert_eq!(ids.len(), 16);
    for actor in &ids {
        g.say(actor, 300);
    }
    for size in [16, 16, 8] {
        g.hands(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        for actor in &ids[..size] {
            g.say(actor, 250);
        }
    }
    assert_eq!(g.board().stage, Stage::DayVote);
    for round in 1..=2 {
        // 全体平票后仍然都有复投权。满额 PK 中每条新质询都要能即时看到并回应。
        for actor in &ids {
            g.target(actor, "vote", Some(actor));
        }
        assert_eq!(g.board().day.pk_round, round);
        for (i, actor) in ids.iter().enumerate() {
            let next = &ids[(i + 1) % ids.len()];
            let question = format!("{round}-{i}{}", "问".repeat(294));
            let out = g.apply(
                actor,
                action("challenge", json!({"target_id":next,"content":question})),
            );
            assert_eq!(out.events[0].visibility, VisibilityScope::Public);
            let view = g.observer();
            let history = view.public_state["dialogue_history"].as_array().unwrap();
            assert_eq!(history.len(), 56);
            assert_eq!(
                history.last().unwrap()["content"],
                out.events[0].payload["content"]
            );
            assert!(
                history.last().unwrap()["content"]
                    .as_str()
                    .unwrap()
                    .ends_with(&question)
            );
            g.say(next, 200);
        }
        assert_eq!(g.board().stage, Stage::DayPkVote);
    }
    g.vote_all(None);
    assert_eq!(g.board().stage, Stage::Night);
}
