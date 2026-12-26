//! 狼人杀原生确定性测试
//!
//! 职责：
//!   1. 用同一套 ABI 验证并发夜间裁决、PK、药水与胜负边界。
//!   2. 对照各权限的事件范围、可用动作与投影检查信息隔离。

use plugin_sdk::{AtpPlugin, PluginRng, abi::*};
use serde_json::{Value, json};

use super::{
    WerewolfGame,
    state::{Board, Stage},
};

const IDS: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

struct Seeded(u64);

impl PluginRng for Seeded {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        self.0
    }
}

struct Fixed(u64);

impl PluginRng for Fixed {
    fn next_u64(&mut self) -> u64 {
        self.0
    }
}

fn request(mut config: Value) -> InitGameInput {
    // 基础回归用例关闭竞选和遗言，相关机制在独立用例中显式开启。
    let rules = config.as_object_mut().unwrap();
    rules.entry("sheriff").or_insert(json!(false));
    rules.entry("last_words").or_insert(json!("off"));
    InitGameInput {
        room_id: "测试房间".into(),
        config,
        rng_seed: 42,
        players: IDS
            .into_iter()
            .enumerate()
            .rev()
            .map(|(seat, id)| RoomPlayer {
                id: id.into(),
                seat_no: (seat + 1) as u32,
                display_name: format!("席位 {}", seat + 1),
                player_type: PlayerType::Ai,
            })
            .collect(),
    }
}

fn roster(count: usize, config: Value) -> InitGameInput {
    let mut input = request(config);
    input.players.truncate(count);
    for seat_no in 7..=count {
        input.players.push(RoomPlayer {
            id: format!("p{seat_no}"),
            seat_no: seat_no as u32,
            display_name: format!("席位 {seat_no}"),
            player_type: PlayerType::Ai,
        });
    }
    input
}

fn scene(view: &ProjectedView) -> (&[TableSeat], &[TableZone], &[TableAction]) {
    let Some(UiDirective::Layout {
        root: LayoutNode::Row { children, .. },
    }) = view.ui_directives.first()
    else {
        panic!("缺少双栏布局")
    };
    let [
        LayoutNode::Item {
            content:
                StageComponent::TableScene {
                    seats,
                    zones,
                    actions,
                },
            ..
        },
        LayoutNode::Item {
            content: StageComponent::NamedSandboxPanel { panel_id },
            ..
        },
    ] = children.as_slice()
    else {
        panic!("缺少牌桌或纪事")
    };
    assert_eq!(panel_id, "journal");
    (seats, zones, actions)
}

fn action(kind: &str, payload: Value) -> GameAction {
    GameAction {
        action_type: kind.into(),
        payload,
        client_req_id: None,
        expected_phase_seq: None,
    }
}

struct Game(PluginState);

impl Game {
    fn expanded(count: usize, config: Value) -> Self {
        // 16 以内所有人数取模均命中当前位置。
        Self(
            WerewolfGame
                .init_game(roster(count, config), &mut Fixed(720719))
                .unwrap()
                .state,
        )
    }

    fn vote_all(&mut self, target: Option<&str>) {
        let board = self.board();
        assert!(matches!(board.stage, Stage::DayVote | Stage::DayPkVote));
        for id in board.living().filter(|id| board.must_act(id)) {
            self.target(id, "vote", target);
        }
    }

    fn new(config: Value) -> Self {
        // 59 对 2 到 6 取余均命中洗牌位置，固定身份顺序便于写出完整对局。
        Self(
            WerewolfGame
                .init_game(request(config), &mut Fixed(59))
                .unwrap()
                .state,
        )
    }

    fn board(&self) -> Board {
        Board::decode(self.0.data.clone()).unwrap()
    }

    fn check(&self, actor: &str, action: GameAction) -> ValidationResult {
        WerewolfGame
            .validate_action(ValidateActionInput {
                state: self.0.data.clone(),
                actor_id: actor.into(),
                action,
            })
            .unwrap()
    }

    fn reject(&self, actor: &str, kind: &str, payload: Value, reason: &str) {
        let action = action(kind, payload);
        match self.check(actor, action.clone()) {
            ValidationResult::Invalid { code, hint, .. } => {
                assert_eq!(code, reason);
                assert!(!hint.unwrap().is_ascii());
            }
            ValidationResult::Valid => panic!("非法动作通过了校验：{reason}"),
        }
        let error = WerewolfGame
            .apply_action(
                ApplyActionInput {
                    state: self.0.clone(),
                    actor_id: actor.into(),
                    action,
                },
                &mut Fixed(59),
            )
            .unwrap_err();
        assert_eq!(error.code, reason);
    }

    fn apply(&mut self, actor: &str, action: GameAction) -> ApplyActionOutput {
        assert_eq!(self.check(actor, action.clone()), ValidationResult::Valid);
        let output = WerewolfGame
            .apply_action(
                ApplyActionInput {
                    state: self.0.clone(),
                    actor_id: actor.into(),
                    action,
                },
                &mut Fixed(59),
            )
            .unwrap();
        self.0 = output.state.clone();
        output
    }

    fn target(&mut self, actor: &str, kind: &str, target: Option<&str>) -> Vec<NewEvent> {
        self.apply(actor, action(kind, json!({"target_id": target})))
            .events
    }

    fn witch(&mut self, kind: &str) -> Vec<NewEvent> {
        self.apply("f", action(kind, json!({}))).events
    }

    fn night(&mut self, first: Option<&str>, second: Option<&str>) -> Vec<NewEvent> {
        self.target("a", "wolf_kill", first);
        assert_eq!(self.0.phase.name, "night");
        self.target("e", "seer_check", Some("a"));
        assert_eq!(self.0.phase.name, "night");
        self.target("b", "wolf_kill", second)
    }

    fn finish_speeches(&mut self) {
        loop {
            if self.board().stage == Stage::Raising {
                let b = self.board();
                for id in b.living().filter(|id| b.must_act(id)) {
                    self.fallback(id).unwrap();
                }
                continue;
            }
            let Some(actor) = self.0.phase.active_speaker_id.clone() else {
                break;
            };
            let old_phase = self.0.phase.name.clone();
            let outcome = self.fallback(&actor).expect("发言席始终有过麦动作");
            if self.0.phase.name == old_phase {
                assert!(outcome.reenter_phase);
            }
        }
    }

    fn votes(&mut self, votes: &[(&str, Option<&str>)]) -> Vec<NewEvent> {
        let mut events = Vec::new();
        for &(actor, target) in votes {
            events.extend(self.target(actor, "vote", target));
        }
        events
    }

    fn fallback(&mut self, actor: &str) -> Option<ApplyActionOutput> {
        WerewolfGame
            .get_fallback_action(FallbackActionInput {
                state: self.0.clone(),
                actor_id: actor.into(),
            })
            .unwrap()
            .map(|action| self.apply(actor, action))
    }

    fn viewer(&self, actor: &str, access: ViewerAccess) -> ViewerContext {
        let identity = self.0.identities.get(actor);
        ViewerContext {
            viewer_id: actor.into(),
            access,
            role_id: identity.and_then(|i| i.role_id.clone()),
            team_id: identity.and_then(|i| i.team_id.clone()),
        }
    }

    fn view(&self, actor: &str, access: ViewerAccess) -> ProjectedView {
        let viewer = self.viewer(actor, access);
        let view = WerewolfGame
            .project_view(ProjectViewInput {
                state: self.0.clone(),
                viewer: viewer.clone(),
            })
            .unwrap();
        assert!(
            WerewolfGame
                .query_agent_context(QueryAgentContextInput {
                    state: self.0.clone(),
                    viewer,
                    query: AgentQuery::Describe,
                })
                .unwrap()
                .is_none()
        );
        assert_eq!(view.viewer_id, actor);
        view
    }
}

#[test]
fn seed_and_seat_order_produce_identical_opening() {
    let mut first = Seeded(42);
    let mut second = Seeded(42);
    let one = WerewolfGame
        .init_game(request(json!({})), &mut first)
        .unwrap();
    let mut explicit = request(json!({
        "witch_allow_self_save": false, "witch_allow_double_potion": false,
        "allow_wolf_empty_kill": true, "victory_mode": "slaughter_side", "max_pk_rounds": 1,
    }));
    explicit.players.reverse();
    explicit.players.push(RoomPlayer {
        id: "gm".into(),
        seat_no: 7,
        display_name: "主持人".into(),
        player_type: PlayerType::Gm,
    });
    let two = WerewolfGame.init_game(explicit, &mut second).unwrap();
    assert_eq!(one, two);
    assert_eq!(first.0, second.0);
    assert_eq!(one.state.phase.floor_mode, FloorMode::Concurrent);
    let seats = one.state.data["seats"].as_array().unwrap();
    assert_eq!(
        seats
            .iter()
            .map(|seat| seat["seat_no"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        (1..=6).collect::<Vec<_>>()
    );
    for (role, count) in [("werewolf", 2), ("villager", 2), ("seer", 1), ("witch", 1)] {
        assert_eq!(
            one.state
                .identities
                .values()
                .filter(|identity| identity.role_id.as_deref() == Some(role))
                .count(),
            count
        );
    }
    for config in [
        json!({"max_pk_rounds": 0}),
        json!({"max_pk_rounds": 3}),
        json!({"victory_mode": "parity"}),
        json!({"allow_wolf_empty_kill": 1}),
    ] {
        assert_eq!(
            WerewolfGame
                .init_game(request(config), &mut Fixed(59))
                .unwrap_err()
                .code,
            "invalid_config"
        );
    }
}

#[test]
fn player_count_controls_villagers_and_rejects_out_of_range_rosters() {
    for count in 5..=17 {
        let input = roster(count, json!({}));
        let result = WerewolfGame.init_game(input, &mut Seeded(42));
        if count == 5 || count == 17 {
            assert_eq!(result.unwrap_err().code, "invalid_players");
            continue;
        }

        let opening = result.unwrap();
        let board = Board::decode(opening.state.data).unwrap();
        assert_eq!(board.seats.len(), count);
        assert_eq!(opening.state.identities.len(), count);
        assert_eq!(opening.events.len(), count + 1);
        for (role, expected) in [
            ("werewolf", count / 3),
            ("seer", 1),
            ("witch", 1),
            ("hunter", usize::from(count >= 9)),
            ("guard", usize::from(count >= 11)),
            ("idiot", usize::from(count >= 14)),
            (
                "villager",
                count
                    - count / 3
                    - 2
                    - usize::from(count >= 9)
                    - usize::from(count >= 11)
                    - usize::from(count >= 14),
            ),
        ] {
            assert_eq!(
                board
                    .roles
                    .values()
                    .filter(|assigned| assigned.id() == role)
                    .count(),
                expected
            );
        }
    }
}

#[test]
fn presets_match_the_server_and_custom_limits_are_enforced() {
    let schema: Value = serde_json::from_str(include_str!("../config_schema.json")).unwrap();
    for preset in schema["x-presets"].as_array().unwrap() {
        let min = preset["when"]["players"][0].as_u64().unwrap_or(6);
        for count in min..=16 {
            let game = Game::expanded(count as usize, preset["config"].clone());
            let board = game.board();
            let public = game.view("observer", ViewerAccess::Spectator).public_state;
            assert!(public.get("revealed_roles").is_none());
            assert!(public["rules"].get("extras").is_none());
            for role in board.roles.values() {
                assert!(!public.to_string().contains(&format!("\"{}\"", role.id())));
            }
            assert_eq!(
                board.roles.values().filter(|r| r.is_wolf()).count(),
                count as usize / 3
            );
            assert!(board.victory().is_none());
            assert_eq!(
                board
                    .roles
                    .values()
                    .filter(|r| r.id() == "wolf_king")
                    .count(),
                usize::from(preset["config"]["wolf_king"] == true)
            );
        }
    }
    for (count, config) in [
        (6, json!({"custom_roles":true})),
        (8, json!({"wolf_king":true})),
        (9, json!({"custom_roles":true,"extras":["hunter","guard"]})),
        (
            12,
            json!({"custom_roles":true,"extras":["hunter","guard","idiot"]}),
        ),
        (13, json!({"custom_roles":true,"extras":["guard","guard"]})),
        (15, json!({"custom_roles":true,"extras":["seer"]})),
        (16, json!({"extras":["guard"]})),
    ] {
        let err = WerewolfGame
            .init_game(roster(count, config), &mut Seeded(42))
            .unwrap_err();
        assert_eq!(err.code, "invalid_config");
    }
    let custom = |extras| {
        Game::expanded(10, json!({"custom_roles":true,"extras":extras}))
            .board()
            .roles
    };
    assert_eq!(custom(["guard", "hunter"]), custom(["hunter", "guard"]));
}

#[test]
fn guard_actions_are_private_and_do_not_stack_with_antidote_or_block_poison() {
    let mut game = Game::expanded(7, json!({"custom_roles":true,"extras":["guard"]}));
    let before = game.view("c", ViewerAccess::Spectator);
    let events = game.target("p7", "guard", Some("c"));
    assert_eq!(
        events[0].visibility,
        VisibilityScope::Players {
            targets: vec!["p7".into()]
        }
    );
    assert_eq!(before, game.view("c", ViewerAccess::Spectator));
    assert_eq!(
        game.view("p7", ViewerAccess::Player).private_state["guard_target"],
        "c"
    );
    game.reject("p7", "guard", json!({"target_id":"a"}), "not_actionable");
    game.night(Some("c"), Some("c"));
    let mut saved = Game(game.0.clone());
    saved.witch("witch_save");
    assert_eq!(saved.board().dawn_deaths, ["c"]);
    let mut poisoned = Game(game.0.clone());
    poisoned.target("f", "witch_poison", Some("c"));
    assert_eq!(poisoned.board().dawn_deaths, ["c"]);
    game.witch("witch_pass");
    assert!(game.board().dawn_deaths.is_empty());
    game.finish_speeches();
    game.vote_all(None);
    let guard = game.view("p7", ViewerAccess::Player);
    assert_eq!(guard.private_state["last_guarded"], "c");
    assert!(
        guard.allowed_actions[0].payload_schema["properties"]["target_id"]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["const"] != "c")
    );
    game.reject("p7", "guard", json!({"target_id":"c"}), "repeat_guard");
    game.target("p7", "guard", None);
    game.night(None, None);
    game.witch("witch_pass");
    game.finish_speeches();
    game.vote_all(None);
    game.target("p7", "guard", Some("c"));
}

#[test]
fn wolf_king_counts_as_wolf_and_majority_wins_before_chain_shots() {
    let mut game = Game::expanded(9, json!({"wolf_king":true}));
    assert_eq!(game.0.identities["a"].team_id.as_deref(), Some("werewolf"));
    assert_eq!(
        game.view("b", ViewerAccess::Player).private_state["wolf_teammates"],
        json!(["a", "p7"])
    );
    let events = game.target("a", "wolf_kill", Some("p8"));
    assert_eq!(
        events[0].visibility,
        VisibilityScope::Players {
            targets: vec!["a".into(), "b".into(), "p7".into()]
        }
    );
    game.target("p7", "wolf_kill", Some("p8"));
    game.target("b", "wolf_kill", Some("p9"));
    game.target("e", "seer_check", Some("a"));
    assert!(game.board().seer_checks["a"].is_wolf);
    assert_eq!(game.board().night.knife.as_deref(), Some("p8"));
    let mut poison = Game(game.0.clone());
    poison.target("f", "witch_poison", Some("p8"));
    assert_eq!(poison.board().stage, Stage::DaySpeech);
    game.witch("witch_pass");
    assert_eq!(game.board().stage, Stage::Shoot);
    assert_eq!(game.0.phase.active_speaker_id.as_deref(), Some("p8"));
    assert!(
        game.view("p8", ViewerAccess::Spectator)
            .allowed_actions
            .is_empty()
    );
    assert_eq!(
        scene(&game.view("p8", ViewerAccess::Player)).2[0].action_type,
        "shoot"
    );
    game.reject("b", "shoot", json!({"target_id":"a"}), "not_actionable");
    game.reject("p8", "shoot", json!({"target_id":"p8"}), "invalid_target");
    game.target("p8", "shoot", Some("a"));
    assert_eq!(game.0.phase.active_speaker_id.as_deref(), Some("a"));
    game.target("a", "shoot", Some("e"));
    assert_eq!(game.board().stage, Stage::DaySpeech);
    assert_eq!(
        game.board().day.speaker_order,
        ["p9", "b", "c", "d", "f", "p7"]
    );
    let view = game.view("a", ViewerAccess::Spectator);
    assert_eq!(
        view.public_state["journal"][0]["shots"],
        json!([[8, 1], [1, 5]])
    );
    assert!(view.public_state.get("revealed_roles").is_none());
}

#[test]
fn journal_separates_dawn_and_exile_shots_in_the_same_round() {
    let mut game = Game::expanded(9, json!({"wolf_king":true}));
    game.night(Some("p8"), Some("p8"));
    game.target("p7", "wolf_kill", None);
    game.witch("witch_pass");
    game.target("p8", "shoot", Some("b"));
    game.finish_speeches();
    game.vote_all(Some("a"));
    game.target("a", "shoot", Some("c"));
    let view = game.view("observer", ViewerAccess::Spectator);
    let record = &view.public_state["journal"][0];
    assert_eq!(record["dawn_shots"], 1);
    assert_eq!(record["shots"], json!([[8, 2], [1, 3]]));
    assert_eq!(record["exiled"], 1);
    assert_eq!(game.board().stage, Stage::Night);
}

#[test]
fn last_wolf_king_can_shoot_before_terminal_reveal_and_exile_can_resume_night() {
    let mut game = Game::expanded(9, json!({"wolf_king":true}));
    game.night(None, None);
    game.target("p7", "wolf_kill", None);
    game.witch("witch_pass");
    game.finish_speeches();
    let mut skip = Game(game.0.clone());
    skip.vote_all(Some("p8"));
    skip.fallback("p8").unwrap();
    assert_eq!(skip.board().stage, Stage::Night);
    assert_eq!(skip.board().round, 2);
    // 只剩狼王、猎人和一名村民。放逐最后的狼王后，宿主尚不能提前结束。
    let mut board = game.board();
    board
        .alive
        .retain(|id| matches!(id.as_str(), "a" | "c" | "p8"));
    game.0.data = board.encode().unwrap();
    assert!(game.board().victory().is_none());
    game.vote_all(Some("a"));
    assert!(game.board().victory().is_none());
    game.target("a", "shoot", Some("p8"));
    assert!(game.board().victory().is_none());
    let events = game.target("p8", "shoot", None);
    assert_eq!(events.last().unwrap().event_type, "roles_revealed");
    assert_eq!(game.board().victory().unwrap().winning_teams, ["good"]);
}

#[test]
fn revealed_idiot_keeps_speech_but_no_vote_and_pk_cannot_deadlock() {
    let mut game = Game::expanded(7, json!({"custom_roles":true,"extras":["idiot"]}));
    game.night(None, None);
    game.witch("witch_pass");
    game.finish_speeches();
    let spectator = game.view("observer", ViewerAccess::Spectator);
    game.target("a", "vote", Some("p7"));
    assert_eq!(game.view("observer", ViewerAccess::Spectator), spectator);
    game.vote_all(Some("p7"));
    assert_eq!(game.board().revealed_idiot.as_deref(), Some("p7"));
    assert!(game.board().alive.contains("p7"));
    game.night(None, None);
    game.witch("witch_pass");
    assert!(game.board().day.speaker_order.contains(&"p7".to_string()));
    game.finish_speeches();
    game.reject("p7", "vote", json!({"target_id":"a"}), "not_actionable");
    game.reject("a", "vote", json!({"target_id":"p7"}), "pk_target");
    for id in IDS {
        game.target(id, "vote", Some(id));
    }
    assert_eq!(game.board().stage, Stage::DayPkSpeech);
    game.finish_speeches();
    assert!(IDS.iter().all(|id| game.board().must_act(id)));
    game.vote_all(Some("b"));
    let view = game.view("observer", ViewerAccess::Spectator);
    assert_eq!(view.public_state["journal"][0]["revealed"], 7);
    assert_eq!(
        view.public_state["journal"][1]["votes"][1],
        json!([2, 2, 2, 2, 2, 2, null])
    );
    assert_eq!(view.public_state["journal"][1]["exiled"], 2);
    assert!(view.public_state.get("pk_candidates").is_none());
}

#[test]
fn rejects_zero_seat_no() {
    let mut input = request(json!({}));
    input.players[0].seat_no = 0;
    assert_eq!(
        WerewolfGame
            .init_game(input, &mut Fixed(59))
            .unwrap_err()
            .code,
        "invalid_players"
    );
}

#[test]
fn split_wolf_intents_resolve_identically_in_any_arrival_order() {
    let mut forward = Game::new(json!({}));
    let mut reverse = Game::new(json!({}));
    forward.night(Some("c"), Some("d"));
    reverse.target("b", "wolf_kill", Some("d"));
    reverse.target("a", "wolf_kill", Some("c"));
    reverse.target("e", "seer_check", Some("a"));
    assert_eq!(forward.0, reverse.0);
    assert_eq!(forward.board().night.knife.as_deref(), Some("d"));
}

#[test]
fn empty_wolf_intent_obeys_config_and_yields_to_non_empty_intent() {
    let mut enabled = Game::new(json!({}));
    enabled.night(None, Some("c"));
    assert_eq!(enabled.board().night.knife.as_deref(), Some("c"));
    let mut disabled = Game::new(json!({"allow_wolf_empty_kill": false}));
    disabled.reject(
        "a",
        "wolf_kill",
        json!({"target_id": null}),
        "empty_kill_disabled",
    );
    disabled.fallback("a").unwrap();
    assert_eq!(disabled.board().night.kills["a"].as_deref(), Some("c"));
    assert!(disabled.fallback("a").is_none());
}

#[test]
fn witch_double_potion_consumes_both_and_dawn_does_not_publish_causes() {
    let mut disabled = Game::new(json!({}));
    disabled.night(Some("c"), Some("c"));
    disabled.reject(
        "f",
        "witch_save_and_poison",
        json!({"target_id": "d"}),
        "double_potion_disabled",
    );
    disabled.witch("witch_save");
    assert!(!disabled.board().antidote);
    assert!(disabled.board().poison);
    assert!(disabled.board().dawn_deaths.is_empty());

    let mut enabled = Game::new(json!({"witch_allow_double_potion": true}));
    enabled.night(Some("c"), Some("c"));
    let events = enabled.target("f", "witch_save_and_poison", Some("d"));
    assert!(!enabled.board().antidote && !enabled.board().poison);
    assert!(enabled.board().alive.contains("c"));
    assert_eq!(enabled.board().dawn_deaths, ["d"]);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].visibility, VisibilityScope::Public);
    assert_eq!(
        events[0].payload,
        json!({"round_num": 1, "deaths": ["d"], "peaceful": false})
    );
    assert_eq!(enabled.0.phase.active_speaker_id.as_deref(), Some("e"));
    let day = enabled.view("e", ViewerAccess::Player);
    let offer = day
        .allowed_actions
        .iter()
        .find(|offer| offer.action_type == "speak")
        .unwrap();
    assert_eq!(offer.payload_schema["x-channel"], "turn");
}

#[test]
fn witch_self_save_and_combination_require_the_self_save_setting() {
    let mut disabled = Game::new(json!({"witch_allow_double_potion": true}));
    disabled.night(Some("f"), Some("f"));
    disabled.reject("f", "witch_save", json!({}), "self_save_disabled");
    disabled.reject(
        "f",
        "witch_save_and_poison",
        json!({"target_id": "c"}),
        "self_save_disabled",
    );
    disabled.witch("witch_pass");
    assert!(!disabled.board().alive.contains("f"));
    assert!(disabled.board().antidote);

    let mut enabled =
        Game::new(json!({"witch_allow_self_save": true, "witch_allow_double_potion": true}));
    enabled.night(Some("f"), Some("f"));
    enabled.target("f", "witch_save_and_poison", Some("c"));
    assert!(enabled.board().alive.contains("f"));
    assert_eq!(enabled.board().dawn_deaths, ["c"]);
}

#[test]
fn second_night_keeps_seats_and_distinguishes_passing_from_poisoning() {
    // 2、3 号狼人，4 号预言家，5 号女巫。首夜救 1 号，白天放逐 2 号。
    let mut game = Game(
        WerewolfGame
            .init_game(request(json!({})), &mut Seeded(799))
            .unwrap()
            .state,
    );
    game.target("c", "wolf_kill", None);
    game.target("d", "seer_check", Some("b"));
    game.target("b", "wolf_kill", Some("a"));
    game.apply("e", action("witch_save", json!({})));
    game.finish_speeches();
    for actor in IDS {
        game.target(actor, "vote", Some("b"));
    }
    game.target("d", "seer_check", Some("a"));
    game.target("c", "wolf_kill", Some("d"));
    let witch = game.view("e", ViewerAccess::Player);
    assert!(witch.private_state.get("knife_target_id").is_none());
    let poison = witch
        .allowed_actions
        .iter()
        .find(|a| a.action_type == "witch_poison")
        .unwrap();
    assert_eq!(
        poison.payload_schema["properties"]["target_id"]["type"],
        json!("string")
    );
    assert_eq!(
        poison.payload_schema["properties"]["target_id"]["oneOf"],
        json!([
            {"const": "a", "title": "席位 1"},
            {"const": "c", "title": "席位 3"},
            {"const": "d", "title": "席位 4"},
            {"const": "f", "title": "席位 6"},
            {"const": "e", "title": "席位 5"}
        ])
    );

    for use_poison in [false, true] {
        let mut branch = Game(game.0.clone());
        if use_poison {
            branch.target("e", "witch_poison", Some("c"));
        } else {
            branch.apply("e", action("witch_pass", json!({})));
        }
        let view = branch.view("e", ViewerAccess::Player);
        assert_eq!(view.players, witch.players);
        assert_eq!(view.players[2].actor_id, "c");
        assert_eq!(view.players[2].seat_no, 3);
        assert_eq!(view.players[3].actor_id, "d");
        assert_eq!(view.players[3].seat_no, 4);
        assert_eq!(view.private_state["poison"], !use_poison);
        assert_eq!(
            view.public_state["last_dawn"]["deaths"],
            if use_poison {
                json!(["c", "d"])
            } else {
                json!(["d"])
            }
        );
        if !use_poison {
            assert_eq!(view.public_state["alive_ids"], json!(["a", "c", "e", "f"]));
        }
        let other = branch.view("a", ViewerAccess::Player);
        assert_eq!(other.public_state, view.public_state);
        assert!(other.private_state.get("poison").is_none());
    }
}

#[test]
fn witch_with_spent_antidote_receives_no_knife_and_dead_witch_is_skipped() {
    for survives in [true, false] {
        let mut game = Game::new(json!({}));
        game.night(Some(if survives { "c" } else { "f" }), None);
        game.witch(if survives { "witch_save" } else { "witch_pass" });
        game.finish_speeches();
        let living: Vec<_> = game.board().alive.into_iter().collect();
        for actor in &living {
            game.fallback(actor).unwrap();
        }
        let events = game.night(Some("d"), None);
        assert!(events.iter().all(|event| event.event_type != "witch_knife"));
        assert!(
            game.view("f", ViewerAccess::Player)
                .private_state
                .get("knife_target_id")
                .is_none()
        );
        if survives {
            assert_eq!(game.board().stage, Stage::NightWitch);
            game.reject("f", "witch_save", json!({}), "antidote_spent");
        } else {
            assert_eq!(game.board().stage, Stage::DaySpeech);
            assert_eq!(game.board().dawn_deaths, ["d"]);
        }
    }
}

#[test]
fn tie_limits_speeches_and_pk_voters_then_exiles_unique_leader() {
    let mut game = Game::new(json!({}));
    game.night(None, None);
    game.witch("witch_pass");
    assert_eq!(game.0.phase.active_speaker_id.as_deref(), Some("a"));
    game.finish_speeches();
    assert_eq!(game.0.phase.floor_mode, FloorMode::Concurrent);
    let early = game.target("a", "vote", Some("c"));
    assert!(early.is_empty());
    assert!(
        game.view("b", ViewerAccess::Player)
            .public_state
            .get("vote_tallies")
            .is_none()
    );
    game.votes(&[
        ("b", Some("c")),
        ("c", Some("d")),
        ("d", Some("d")),
        ("e", None),
        ("f", None),
    ]);
    assert_eq!(game.board().stage, Stage::DayPkSpeech);
    let spectator = game.view("observer", ViewerAccess::Spectator);
    let (seats, _, _) = scene(&spectator);
    assert_eq!(
        seats
            .iter()
            .filter(|seat| {
                seat.badges
                    .iter()
                    .any(|badge| badge.label == "PK" && badge.tone == BadgeTone::Neutral)
            })
            .map(|seat| seat.actor_id.as_str())
            .collect::<Vec<_>>(),
        game.board()
            .day
            .pk_candidates
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    );
    assert_eq!(game.0.phase.active_speaker_id.as_deref(), Some("c"));
    assert_eq!(game.board().day.speaker_order, ["c", "d"]);
    game.finish_speeches();
    game.reject("c", "vote", json!({"target_id": "d"}), "not_actionable");
    game.reject("a", "vote", json!({"target_id": "b"}), "pk_target");
    game.votes(&[
        ("a", Some("c")),
        ("b", Some("c")),
        ("e", Some("d")),
        ("f", None),
    ]);
    assert_eq!(game.board().stage, Stage::Night);
    assert_eq!(game.board().day.exiled.as_deref(), Some("c"));
    assert!(!game.board().alive.contains("c"));
    assert_eq!(game.board().day.tallies.len(), 2);
    let spectator = game.view("observer", ViewerAccess::Spectator);
    assert!(
        spectator.public_state["summary"]
            .as_str()
            .unwrap()
            .contains("放逐")
    );
}

#[test]
fn full_table_tie_and_repeated_pk_end_in_peace_at_configured_limit() {
    for max in [1, 2] {
        let mut game = Game::new(json!({"max_pk_rounds": max}));
        game.night(None, None);
        game.witch("witch_pass");
        game.finish_speeches();
        let votes = [
            ("a", Some("b")),
            ("b", Some("c")),
            ("c", Some("d")),
            ("d", Some("e")),
            ("e", Some("f")),
            ("f", Some("a")),
        ];
        game.votes(&votes);
        assert_eq!(game.board().day.pk_candidates, IDS);
        for round in 1..=max {
            assert_eq!(game.board().day.pk_round, round);
            game.finish_speeches();
            assert!(IDS.iter().all(|actor| game.board().must_act(actor)));
            let events = game.votes(&votes);
            assert_eq!(
                events
                    .iter()
                    .any(|event| event.event_type == "peaceful_day"),
                round == max
            );
        }
        assert_eq!(game.board().stage, Stage::Night);
        assert_eq!(game.board().round, 2);
        assert_eq!(game.board().alive.len(), 6);
        assert_eq!(game.board().day.tallies.len(), max as usize + 1);
        game.night(None, None);
        game.witch("witch_pass");
        assert_eq!(game.0.phase.active_speaker_id.as_deref(), Some("b"));
    }
}

#[test]
fn pk_abstention_resolves_without_another_pk() {
    let mut game = Game::new(json!({"max_pk_rounds": 2}));
    game.night(None, None);
    game.witch("witch_pass");
    game.finish_speeches();
    game.votes(&[
        ("a", Some("c")),
        ("b", Some("d")),
        ("c", None),
        ("d", None),
        ("e", None),
        ("f", None),
    ]);
    game.finish_speeches();
    let events = game.votes(&[("a", None), ("b", None), ("e", None), ("f", None)]);
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "peaceful_day")
    );
    assert_eq!(game.board().stage, Stage::Night);
    assert_eq!(game.board().alive.len(), 6);
}

#[test]
fn victory_modes_use_the_configured_survivor_groups() {
    for (mode, eliminated, expected) in [
        (
            "slaughter_side",
            &["c", "d"][..],
            Some(("werewolf", "villagers_eliminated")),
        ),
        (
            "slaughter_side",
            &["e", "f"][..],
            Some(("werewolf", "powers_eliminated")),
        ),
        (
            "slaughter_side",
            &["a", "b"][..],
            Some(("good", "wolves_eliminated")),
        ),
        ("eliminate_all", &["c", "d"][..], None),
        ("eliminate_all", &["e", "f"][..], None),
        (
            "eliminate_all",
            &["c", "d", "e", "f"][..],
            Some(("werewolf", "good_eliminated")),
        ),
        (
            "eliminate_all",
            &["a", "b", "c", "d"][..],
            Some(("good", "wolves_eliminated")),
        ),
    ] {
        let mut board = Game::new(json!({"victory_mode": mode})).board();
        for id in eliminated {
            board.alive.remove(*id);
        }
        let victory = WerewolfGame
            .check_victory(CheckVictoryInput {
                state: board.encode().unwrap(),
            })
            .unwrap();
        assert_eq!(
            victory
                .as_ref()
                .map(|v| (v.winning_teams[0].as_str(), v.reason.as_str())),
            expected
        );
    }
}

#[test]
fn dawn_checks_victory_and_roles_only_become_public_at_terminal_state() {
    let mut game = Game::new(json!({}));
    game.night(Some("d"), Some("d"));
    assert!(
        game.view("a", ViewerAccess::Spectator)
            .public_state
            .get("revealed_roles")
            .is_none()
    );
    let events = game.target("f", "witch_poison", Some("c"));
    assert_eq!(game.board().stage, Stage::Finished);
    assert_eq!(events[0].payload["deaths"], json!(["c", "d"]));
    assert_eq!(events[1].event_type, "roles_revealed");
    let view = game.view("a", ViewerAccess::Spectator);
    assert_eq!(view.public_state["revealed_roles"]["e"], "seer");
    assert_eq!(
        view.public_state["victory"]["reason"],
        "villagers_eliminated"
    );
    let (seats, zones, actions) = scene(&view);
    assert!(actions.is_empty());
    assert_eq!(zones[0].cards[0].asset_id, "phase-day");
    let summary = view.public_state["summary"].as_str().unwrap();
    assert!(summary.contains("狼人阵营获胜"));
    assert!(summary.contains("黎明"));
    assert_eq!(seats.iter().filter(|seat| seat.dimmed).count(), 2);
    assert!(seats.iter().filter(|seat| seat.dimmed).all(|seat| {
        seat.badges
            .iter()
            .any(|badge| badge.label == "出局" && badge.tone == BadgeTone::Danger)
    }));
    assert!(seats.iter().all(|seat| seat.shown.len() == 1));
    assert!(game.fallback("a").is_none());
}

#[test]
fn views_and_private_events_respect_role_and_access() {
    let init = WerewolfGame
        .init_game(request(json!({})), &mut Fixed(59))
        .unwrap();
    for (id, event) in IDS.iter().zip(init.events.iter().skip(1)) {
        assert_eq!(
            event.visibility,
            VisibilityScope::Players {
                targets: vec![(*id).into()]
            }
        );
    }
    let mut game = Game(init.state);
    let chat = "密聊：先比较两个白天的票型。";
    let wolf = game.view("a", ViewerAccess::Player);
    let offer = wolf
        .allowed_actions
        .iter()
        .find(|offer| offer.action_type == "private_chat")
        .unwrap();
    assert_eq!(offer.payload_schema["x-channel"], "team");
    assert!(
        !game
            .view("c", ViewerAccess::Player)
            .allowed_actions
            .iter()
            .any(|offer| offer.action_type == "private_chat")
    );
    for _ in 0..2 {
        let output = game.apply("a", action("private_chat", json!({"content": chat})));
        assert_eq!(
            output.events[0].visibility,
            VisibilityScope::Players {
                targets: vec!["a".into(), "b".into()]
            }
        );
    }
    game.reject("a", "private_chat", json!({"content": chat}), "chat_limit");
    let found = game.target("e", "seer_check", Some("a"));
    assert_eq!(
        found[0].visibility,
        VisibilityScope::Players {
            targets: vec!["e".into()]
        }
    );
    assert_eq!(found[0].payload["is_wolf"], true);
    game.target("a", "wolf_kill", Some("c"));
    let knife = game.target("b", "wolf_kill", None);
    assert_eq!(
        knife[0].visibility,
        VisibilityScope::Players {
            targets: vec!["a".into(), "b".into()]
        }
    );
    assert_eq!(
        knife[1].visibility,
        VisibilityScope::Players {
            targets: vec!["f".into()]
        }
    );
    assert_eq!(knife[1].payload["target_id"], "c");
    assert!(game.0.phase.active_speaker_id.is_none());

    let spectator = game.view("a", ViewerAccess::Spectator);
    assert_eq!(spectator.private_state, json!({}));
    assert!(spectator.allowed_actions.is_empty());
    let (seats, zones, actions) = scene(&spectator);
    assert_eq!(spectator.public_state["summary"], "6 人存活");
    assert_eq!(zones[0].cards[0].asset_id, "phase-night");
    assert!(actions.is_empty());
    assert_eq!(seats.len(), IDS.len());
    assert!(seats.iter().all(|seat| seat.status == "存活"
        && seat.shown.is_empty()
        && seat.badges.is_empty()
        && seat.concealed == 0
        && seat.back_asset.is_none()
        && seat.token_asset.is_none()
        && !seat.dimmed));
    for id in IDS {
        let view = game.view(id, ViewerAccess::Player);
        assert_eq!(view.public_state, spectator.public_state);
        let (player_seats, player_zones, _) = scene(&view);
        assert_eq!(player_seats, seats);
        assert_eq!(player_zones, zones);
        assert!(view.active_speaker_id.is_none());
        let card_ids: Vec<_> = view
            .ui_directives
            .iter()
            .filter_map(|ui| match ui {
                UiDirective::SecretDrawer {
                    entries,
                    press_to_reveal: true,
                } => Some(entries),
                _ => None,
            })
            .flatten()
            .filter_map(|entry| entry.asset_id.clone())
            .collect();
        let role = view.private_state["role_id"].as_str().unwrap();
        assert_eq!(card_ids, [format!("role-{role}")]);
        assert!(!spectator.public_state.to_string().contains(&card_ids[0]));
        assert_eq!(
            view.private_state.get("dialogue_history").is_some(),
            matches!(id, "a" | "b")
        );
        assert_eq!(view.private_state.get("seer_checks").is_some(), id == "e");
        assert_eq!(
            view.private_state.get("knife_target_id").is_some(),
            id == "f"
        );
        assert_eq!(view.allowed_actions.is_empty(), id != "f");
        assert_eq!(view.phase, if id == "f" { "night_witch" } else { "night" });
        assert_eq!(
            serde_json::to_string(&view).unwrap().contains(chat),
            matches!(id, "a" | "b")
        );
    }
    assert_eq!(
        game.view("b", ViewerAccess::Player).private_state["wolf_teammates"],
        json!(["a"])
    );
    assert_eq!(
        game.view("c", ViewerAccess::Player).private_state,
        json!({"role_id": "villager", "team_id": "good"})
    );
    assert_eq!(
        game.view("e", ViewerAccess::Player).private_state["seer_checks"]["a"]["is_wolf"],
        true
    );
    assert_eq!(
        game.view("f", ViewerAccess::Player).private_state["knife_target_id"],
        "c"
    );
    for access in [
        ViewerAccess::GameMaster,
        ViewerAccess::AuthorizedSpectator,
        ViewerAccess::AuthorizedReplay,
    ] {
        let view = game.view("supervisor", access);
        assert_eq!(view.public_state, spectator.public_state);
        assert_eq!(view.private_state["roles"]["f"], "witch");
        assert!(view.allowed_actions.is_empty());
        let (seats, _, actions) = scene(&view);
        assert!(actions.is_empty());
        assert!(seats.iter().all(|seat| seat.shown.is_empty()));
        assert!(view.ui_directives.iter().any(|directive| matches!(directive, UiDirective::SecretDrawer { entries, press_to_reveal: false }
            if entries.len() == 6 && entries.iter().any(|entry| entry.asset_id.as_deref() == Some("role-witch")))));
    }
    let mut spoofed = game.viewer("c", ViewerAccess::Player);
    spoofed.role_id = Some("werewolf".into());
    spoofed.team_id = Some("werewolf".into());
    let view = WerewolfGame
        .project_view(ProjectViewInput {
            state: game.0.clone(),
            viewer: spoofed,
        })
        .unwrap();
    assert_eq!(view.private_state, json!({}));
    assert!(view.allowed_actions.is_empty());
}

#[test]
fn presentation_isolates_night_peek_and_emits_dawn_phase_and_elimination() {
    let mut game = Game::new(json!({}));
    let seer_events = game
        .apply("e", action("seer_check", json!({"target_id": "a"})))
        .events;
    let seer_viewer = game.viewer("e", ViewerAccess::Player);
    let villager_viewer = game.viewer("c", ViewerAccess::Player);
    let spectator_viewer = game.viewer("spec", ViewerAccess::Spectator);

    let filter = |events: &[NewEvent], viewer: &ViewerContext| -> Vec<GameEvent> {
        events
            .iter()
            .enumerate()
            .filter(|(_, e)| match &e.visibility {
                VisibilityScope::Public => true,
                VisibilityScope::Players { targets } => {
                    viewer.access == ViewerAccess::Player && targets.contains(&viewer.viewer_id)
                }
                VisibilityScope::Teams { targets } => {
                    viewer.access == ViewerAccess::Player
                        && viewer.team_id.as_ref().is_some_and(|t| targets.contains(t))
                }
                _ => false,
            })
            .map(|(i, e)| GameEvent {
                seq: i as u64 + 1,
                event_type: e.event_type.clone(),
                actor_id: e.actor_id.clone(),
                payload: e.payload.clone(),
                visibility: e.visibility.clone(),
                created_at_ms: 0,
            })
            .collect()
    };

    let seer_pres = WerewolfGame
        .project_presentation(ProjectPresentationInput {
            state: game.0.clone(),
            viewer: seer_viewer.clone(),
            step_events: filter(&seer_events, &seer_viewer),
        })
        .unwrap()
        .expect("预言家应收到查验窥视演出");
    assert!(seer_pres.cues.iter().any(|c| {
        c.kind == MotionKind::Peek
            && c.face == Some(CardFace::Up)
            && c.result.as_deref() == Some("查验：狼人")
    }));

    // 村民和普通观众收不到任何夜间查验演出。
    for other in [&villager_viewer, &spectator_viewer] {
        let pres = WerewolfGame
            .project_presentation(ProjectPresentationInput {
                state: game.0.clone(),
                viewer: other.clone(),
                step_events: filter(&seer_events, other),
            })
            .unwrap();
        assert!(pres.is_none());
    }

    // 完成狼刀和女巫跳过，验证黎明转场与倒牌淘汰原语。
    game.apply("a", action("wolf_kill", json!({"target_id": "c"})));
    game.apply("b", action("wolf_kill", json!({"target_id": "c"})));
    let dawn_events = game.apply("f", action("witch_pass", json!({}))).events;
    let dawn_pres = WerewolfGame
        .project_presentation(ProjectPresentationInput {
            state: game.0.clone(),
            viewer: villager_viewer.clone(),
            step_events: filter(&dawn_events, &villager_viewer),
        })
        .unwrap()
        .expect("天亮应收到阶段转场与倒牌演出");
    assert!(dawn_pres.cues.iter().any(|c| c.kind == MotionKind::Phase));
    assert!(dawn_pres.cues.iter().any(|c| {
        c.kind == MotionKind::Eliminate
            && c.to
                == Some(BoardAnchor::Seat {
                    actor_id: "c".into(),
                })
    }));
}

#[test]
fn opening_projection_omits_empty_optional_fields() {
    let game = Game::new(json!({}));
    let wolf = game.view("a", ViewerAccess::Player);
    assert!(wolf.public_state.get("last_dawn").is_none());
    assert!(wolf.public_state.get("dialogue_history").is_none());
    assert!(wolf.public_state.get("vote_tallies").is_none());
    assert!(wolf.public_state.get("pk_candidates").is_none());
    assert!(wolf.public_state.get("exiled_id").is_none());
    assert!(wolf.private_state.get("dialogue_history").is_none());
    assert!(wolf.private_state.get("wolf_intents").is_none());

    let seer = game.view("e", ViewerAccess::Player);
    assert!(seer.private_state.get("seer_checks").is_none());
}

#[test]
fn schema_1_3_layout_and_target_schemas_cover_all_phases_and_roles() {
    fn assert_schema_1_3(view: &ProjectedView) {
        let dumped = serde_json::to_string(view).unwrap();
        assert!(!dumped.contains("\"target_selector\""));
        assert!(!dumped.contains("\"center_note\""));
        let (_, _, actions) = scene(view);
        assert_eq!(
            actions.len(),
            view.allowed_actions
                .iter()
                .filter(|a| a.payload_schema["properties"].get("target_id").is_some())
                .count()
        );
        assert_eq!(
            view.ui_directives
                .iter()
                .filter(|d| matches!(d, UiDirective::Layout { .. }))
                .count(),
            1
        );
    }

    // 1. 夜晚：允许空刀 vs 禁止空刀，以及预言家查验候选（排除自己，带显示名）。
    let empty_allowed = Game::new(json!({"allow_wolf_empty_kill": true}));
    let wolf_view = empty_allowed.view("a", ViewerAccess::Player);
    assert_schema_1_3(&wolf_view);
    let wolf_kill = wolf_view
        .allowed_actions
        .iter()
        .find(|a| a.action_type == "wolf_kill")
        .unwrap();
    let wk_target = &wolf_kill.payload_schema["properties"]["target_id"];
    assert!(
        wk_target.get("type").is_none(),
        "允许 null 时不能叠加 type: string"
    );
    let wk_opts = wk_target["oneOf"].as_array().unwrap();
    assert_eq!(
        wk_opts.last().unwrap(),
        &json!({"const": null, "title": "空刀"})
    );
    assert_eq!(wk_opts[0], json!({"const": "c", "title": "席位 3"}));

    let empty_disabled = Game::new(json!({"allow_wolf_empty_kill": false}));
    let wolf_no_empty = empty_disabled.view("a", ViewerAccess::Player);
    assert_schema_1_3(&wolf_no_empty);
    let wk2 = wolf_no_empty
        .allowed_actions
        .iter()
        .find(|a| a.action_type == "wolf_kill")
        .unwrap();
    let wk2_target = &wk2.payload_schema["properties"]["target_id"];
    assert_eq!(wk2_target["type"], json!("string"));
    assert!(
        wk2_target["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| !o["const"].is_null())
    );

    let seer_view = empty_allowed.view("e", ViewerAccess::Player);
    assert_schema_1_3(&seer_view);
    let seer_check = seer_view
        .allowed_actions
        .iter()
        .find(|a| a.action_type == "seer_check")
        .unwrap();
    let sc_target = &seer_check.payload_schema["properties"]["target_id"];
    assert_eq!(sc_target["type"], json!("string"));
    let sc_consts: Vec<_> = sc_target["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["const"].as_str().unwrap())
        .collect();
    assert!(!sc_consts.contains(&"e"));
    assert_eq!(sc_consts.len(), 5);

    // 2. 女巫阶段：同夜双药时 witch_poison 与 witch_save_and_poison 均带显示名且不可空。
    let mut game = Game::new(json!({"witch_allow_double_potion": true}));
    game.night(Some("c"), Some("c"));
    let witch_view = game.view("f", ViewerAccess::Player);
    assert_schema_1_3(&witch_view);
    for kind in ["witch_poison", "witch_save_and_poison"] {
        let act = witch_view
            .allowed_actions
            .iter()
            .find(|a| a.action_type == kind)
            .unwrap();
        let target = &act.payload_schema["properties"]["target_id"];
        assert_eq!(target["type"], json!("string"));
        let opts = target["oneOf"].as_array().unwrap();
        assert_eq!(
            opts.last().unwrap(),
            &json!({"const": "f", "title": "席位 6"})
        );
    }

    // 3. 白天发言 -> 白天投票 -> 平票 PK 发言 -> PK 投票（验证弃票 null 与候选收窄）。
    game.witch("witch_save");
    assert_schema_1_3(&game.view("a", ViewerAccess::Player));
    game.finish_speeches();
    let day_vote = game.view("a", ViewerAccess::Player);
    assert_schema_1_3(&day_vote);
    let vote_target = &day_vote.allowed_actions[0].payload_schema["properties"]["target_id"];
    assert!(vote_target.get("type").is_none());
    let vote_opts = vote_target["oneOf"].as_array().unwrap();
    assert_eq!(
        vote_opts.last().unwrap(),
        &json!({"const": null, "title": "弃票"})
    );
    assert_eq!(vote_opts.len(), 7);

    game.votes(&[
        ("a", Some("c")),
        ("b", Some("c")),
        ("c", Some("d")),
        ("d", Some("d")),
        ("e", None),
        ("f", None),
    ]);
    game.finish_speeches();
    let pk_vote = game.view("a", ViewerAccess::Player);
    assert_schema_1_3(&pk_vote);
    let pk_target = &pk_vote.allowed_actions[0].payload_schema["properties"]["target_id"];
    assert!(pk_target.get("type").is_none());
    assert_eq!(
        pk_target["oneOf"],
        json!([
            {"const": "c", "title": "席位 3"},
            {"const": "d", "title": "席位 4"},
            {"const": null, "title": "弃票"}
        ])
    );
}
#[test]
fn eliminated_wolf_reconnect_cannot_read_or_send_the_next_night() {
    let mut game = Game::new(json!({}));
    game.night(None, None);
    game.witch("witch_pass");
    game.finish_speeches();
    game.target("a", "vote", None);
    let own = game.view("a", ViewerAccess::Player);
    assert_eq!(own.private_state.get("own_ballot"), Some(&Value::Null));
    assert!(
        game.view("b", ViewerAccess::Player)
            .private_state
            .get("own_ballot")
            .is_none()
    );
    for id in ["b", "c", "d", "e", "f"] {
        game.target(id, "vote", Some("a"));
    }
    assert_eq!(game.board().stage, Stage::Night);
    let chat = game.apply(
        "b",
        action("private_chat", json!({"content":"第二夜的密谈"})),
    );
    let kills = game.target("b", "wolf_kill", Some("c"));
    for ev in [&chat.events[0], &kills[0]] {
        assert_eq!(
            ev.visibility,
            VisibilityScope::Players {
                targets: vec!["b".into()]
            }
        );
    }
    let dead = game.view("a", ViewerAccess::Player);
    assert!(dead.allowed_actions.is_empty());
    for key in ["wolf_intents", "dialogue_history", "own_ballot"] {
        assert!(dead.private_state.get(key).is_none());
    }
    assert!(!json!(dead).to_string().contains("第二夜的密谈"));
    assert_eq!(
        game.view("b", ViewerAccess::Player).private_state["wolf_intents"]["b"],
        "c"
    );
    game.reject(
        "a",
        "private_chat",
        json!({"content":"不能再发言"}),
        "not_actionable",
    );
    game.reject("a", "wolf_kill", json!({"target_id":"c"}), "not_actionable");
}

#[test]
fn fallback_breaks_peaceful_cycles_without_disabling_voluntary_empty_kills() {
    let mut game = Game::new(json!({}));
    for actor in ["a", "b", "e", "f"] {
        game.fallback(actor).unwrap();
    }
    game.finish_speeches();
    for actor in IDS {
        game.fallback(actor).unwrap();
    }
    assert_eq!(game.board().round, 2);
    assert_eq!(game.board().alive.len(), 6);
    game.target("a", "wolf_kill", None);
    game.fallback("b").unwrap();
    assert_eq!(game.board().night.kills["b"].as_deref(), Some("c"));

    for count in 6..=16 {
        for mode in ["slaughter_side", "eliminate_all"] {
            let input = roster(
                count,
                json!({"victory_mode":mode,"wolf_king":count>=9,"last_words":"all","sheriff":true}),
            );
            let mut game = Game(
                WerewolfGame
                    .init_game(input, &mut Seeded(42))
                    .unwrap()
                    .state,
            );
            // 每天还需收齐最多 16 份举手决定。
            for _ in 0..1536 {
                let board = game.board();
                if board.stage == Stage::Finished {
                    break;
                }
                let actor = board
                    .seats
                    .iter()
                    .map(|s| s.actor_id.as_str())
                    .find(|id| board.must_act(id))
                    .unwrap();
                game.fallback(actor).unwrap();
            }
            assert!(game.board().victory().is_some());
            assert_eq!(game.board().stage, Stage::Finished);
        }
    }
}

#[path = "council_tests.rs"]
mod council_tests;

#[path = "cupid_tests.rs"]
mod cupid_tests;

#[path = "special_tests.rs"]
mod special_tests;

#[path = "discussion_tests.rs"]
mod discussion_tests;
