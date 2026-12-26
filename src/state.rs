//! 狼人杀权威状态
//!
//! 职责：
//!   1. 定义可持久化的板子配置、席位、身份与阶段数据。
//!   2. 维护行动席位与胜负判定所使用的共享规则。

use super::discussion::{Discussion, DiscussionMode};
use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    string::String,
    vec,
    vec::Vec,
};
use plugin_sdk::abi::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 底牌决定技能和查验结果，实际胜利阵营由牵线结果决定。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Role {
    Werewolf,
    Villager,
    Seer,
    Witch,
    Hunter,
    Guard,
    Idiot,
    WolfKing,
    // 两张王的标识互不包含，避免私密值子串审计把白狼王卡面当作狼王身份。
    #[serde(rename = "white_king")]
    WhiteWolfKing,
    HiddenWolf,
    Knight,
    Dreamer,
    Cupid,
}

impl Role {
    /// 返回引擎用于定向投递的角色标识。
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Werewolf => "werewolf",
            Self::Villager => "villager",
            Self::Seer => "seer",
            Self::Witch => "witch",
            Self::Hunter => "hunter",
            Self::Guard => "guard",
            Self::Idiot => "idiot",
            Self::WolfKing => "wolf_king",
            Self::WhiteWolfKing => "white_king",
            Self::HiddenWolf => "hidden_wolf",
            Self::Knight => "knight",
            Self::Dreamer => "dreamer",
            Self::Cupid => "cupid",
        }
    }

    /// 初始阵营。
    pub(super) fn team(self) -> &'static str {
        if self.is_wolf() { "werewolf" } else { "good" }
    }

    pub(super) fn is_wolf(self) -> bool {
        self.in_pack() || self == Self::HiddenWolf
    }

    /// 互认、密聊和查验均按明狼判定。阵营与骑士决斗按真实狼牌判定。
    pub(super) fn in_pack(self) -> bool {
        matches!(self, Self::Werewolf | Self::WolfKing | Self::WhiteWolfKing)
    }

    pub(super) fn can_shoot(self) -> bool {
        matches!(self, Self::Hunter | Self::WolfKing)
    }
}

/// 狼人获胜所需的淘汰条件。
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum VictoryMode {
    #[default]
    SlaughterSide,
    EliminateAll,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CupidMode {
    #[default]
    Off,
    Free,
    Mixed,
}

/// 遗言资格。自爆始终没有遗言。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum LastWords {
    Off,
    Standard,
    All,
}

/// 开局时锁定的可配规则。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Config {
    pub(super) discussion_mode: DiscussionMode,
    pub(super) cupid_mode: CupidMode,
    pub(super) sheriff: bool,
    pub(super) wolf_explode: bool,
    pub(super) last_words: LastWords,
    pub(super) custom_roles: bool,
    pub(super) extras: Vec<Role>,
    pub(super) wolf_king: bool,
    pub(super) white_wolf_king: bool,
    pub(super) hidden_wolf: bool,
    pub(super) witch_allow_self_save: bool,
    pub(super) witch_allow_double_potion: bool,
    pub(super) allow_wolf_empty_kill: bool,
    victory_mode: VictoryMode,
    pub(super) max_pk_rounds: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            discussion_mode: DiscussionMode::Standard,
            cupid_mode: CupidMode::Off,
            sheriff: true,
            wolf_explode: true,
            last_words: LastWords::Standard,
            custom_roles: false,
            extras: Vec::new(),
            wolf_king: false,
            white_wolf_king: false,
            hidden_wolf: false,
            witch_allow_self_save: false,
            witch_allow_double_potion: false,
            allow_wolf_empty_kill: true,
            victory_mode: VictoryMode::SlaughterSide,
            max_pk_rounds: 1,
        }
    }
}

impl Config {
    /// 仅公开结算开关。阵容另以中文数量表展示，避免把内部身份标识放进公共数据。
    pub(super) fn public_rules(&self) -> Value {
        serde_json::json!({
            "discussion_mode": self.discussion_mode,
            "cupid_mode": self.cupid_mode,
            "sheriff": self.sheriff,
            "wolf_explode": self.wolf_explode,
            "last_words": self.last_words,
            "victory_mode": self.victory_mode,
            "max_pk_rounds": self.max_pk_rounds,
            "witch_allow_self_save": self.witch_allow_self_save,
            "witch_allow_double_potion": self.witch_allow_double_potion,
            "allow_wolf_empty_kill": self.allow_wolf_empty_kill,
        })
    }

    /// 保留原 6～8 人的洗牌顺序。自选身份按固定顺序入牌，勾选顺序不影响种子。
    pub(super) fn deck(&self, count: usize) -> Result<Vec<Role>, AbiError> {
        use Role::*;
        let wolves = count / 3;
        let limit = match count {
            6 => 0,
            7..=9 => 1,
            10..=12 => 2,
            _ => 3,
        };
        let recommended = match count {
            6..=8 => 0,
            9..=10 => 1,
            11..=13 => 2,
            _ => 3,
        };
        let powers = [Hunter, Guard, Idiot, Knight, Dreamer];
        let extras: Vec<_> = if self.custom_roles {
            powers
                .into_iter()
                .filter(|r| self.extras.contains(r))
                .collect()
        } else {
            powers[..recommended].to_vec()
        };
        if (self.custom_roles && (count == 6 || extras.len() != self.extras.len()))
            || (!self.custom_roles && !self.extras.is_empty())
            || extras.len() > limit
        {
            return Err(AbiError::new(
                "invalid_config",
                "请按人数上限自选神职，每种身份只能加入一次",
            ));
        }
        if (self.wolf_king || self.white_wolf_king || self.hidden_wolf) && count < 9 {
            return Err(AbiError::new("invalid_config", "特殊狼牌至少需要 9 人"));
        }
        let mut deck = vec![Werewolf, Werewolf, Villager, Villager, Seer, Witch];
        deck.resize(4 + wolves, Werewolf);
        let mut wolf_slots = deck.iter_mut().filter(|r| **r == Werewolf);
        for (enabled, role) in [
            (self.wolf_king, WolfKing),
            (self.white_wolf_king, WhiteWolfKing),
            (self.hidden_wolf, HiddenWolf),
        ] {
            if enabled {
                *wolf_slots.next().expect("9 人起至少有三张狼牌") = role;
            }
        }
        deck.extend(extras);
        if self.cupid_mode != CupidMode::Off {
            if count < 8 {
                return Err(AbiError::new("invalid_config", "丘比特至少需要 8 人"));
            }
            deck.push(Cupid);
        }
        deck.resize(count, Villager);
        Ok(deck)
    }

    /// 应用缺省字段并检查 PK 次数的约束。
    pub(super) fn read(value: Value) -> Result<Self, AbiError> {
        let config: Self = serde_json::from_value(value).map_err(|_| {
            AbiError::new(
                "invalid_config",
                "规则配置含未知字段、类型错误或非法胜利模式",
            )
        })?;
        if !(1..=2).contains(&config.max_pk_rounds) {
            return Err(AbiError::new("invalid_config", "PK 轮次上限须为 1 或 2"));
        }
        Ok(config)
    }
}

/// 从首夜到终局的权威阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    Matchmaking,
    Night,
    NightWitch,
    SheriffSignup,
    SheriffSpeech,
    SheriffWithdraw,
    SheriffVote,
    SheriffOrder,
    BadgeTransfer,
    LastWords,
    DaySpeech,
    Raising,
    Debate,
    Reply,
    SheriffSummary,
    DayVote,
    DayPkSpeech,
    DayPkVote,
    Shoot,
    Finished,
}

impl Stage {
    /// 返回房间计时和客户端使用的阶段名称。
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Matchmaking => "matchmaking",
            Self::Night => "night",
            Self::NightWitch => "night_witch",
            Self::SheriffSignup => "sheriff_signup",
            Self::SheriffSpeech => "sheriff_speech",
            Self::SheriffWithdraw => "sheriff_withdraw",
            Self::SheriffVote => "sheriff_vote",
            Self::SheriffOrder => "sheriff_order",
            Self::BadgeTransfer => "badge_transfer",
            Self::LastWords => "last_words",
            Self::DaySpeech => "day_speech",
            Self::Raising => "raising",
            Self::Debate => "debate",
            Self::Reply => "reply",
            Self::SheriffSummary => "sheriff_summary",
            Self::DayVote => "day_vote",
            Self::DayPkSpeech => "day_pk_speech",
            Self::DayPkVote => "day_pk_vote",
            Self::Shoot => "shoot",
            Self::Finished => "finished",
        }
    }

    /// 发言阶段逐席过麦，其余阶段收集各席独立动作。
    pub(super) fn floor(self) -> FloorMode {
        match self {
            Self::DaySpeech
            | Self::Debate
            | Self::Reply
            | Self::SheriffSummary
            | Self::DayPkSpeech
            | Self::Shoot
            | Self::SheriffSpeech
            | Self::SheriffOrder
            | Self::BadgeTransfer
            | Self::LastWords => FloorMode::Sequential,
            _ => FloorMode::Concurrent,
        }
    }
}

/// 一条已向对应频道发布的发言。
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Speech {
    pub(super) actor_id: String,
    pub(super) content: String,
}

/// 预言家对一名玩家的最近查验。
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Check {
    pub(super) round_num: u32,
    pub(super) is_wolf: bool,
}

/// 本夜的秘密临时数据，每晚重置。
#[derive(Default, Debug, Serialize, Deserialize)]
pub(super) struct Night {
    pub(super) kills: BTreeMap<String, Option<String>>,
    pub(super) chat: Vec<Speech>,
    pub(super) checked: bool,
    pub(super) knife: Option<String>,
    pub(super) guarded: Option<String>,
    pub(super) guard_done: bool,
    pub(super) dream: Option<String>,
}

/// 一次完整票型；收齐之前只存于权威状态。
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Tally {
    pub(super) pk_round: u8,
    pub(super) ballots: BTreeMap<String, Option<String>>,
    pub(super) sheriff_id: Option<String>,
}

/// 16 人深度局首轮 16 席及额外 40 次。竞选和多轮 PK 共用滚动窗口，
/// 完整发言留在公开事件，避免超长白天的每次 WASM 调用都编解码全部历史。
impl Day {
    pub(super) fn record_speech(&mut self, speech: Speech) {
        const MAX_SPEECHES: usize = 56;
        if self.speeches.len() >= MAX_SPEECHES {
            self.speeches.pop_front();
        }
        self.speeches.push_back(speech);
    }
}

/// 最近一轮白天的发言、PK 与票型。
#[derive(Default, Debug, Serialize, Deserialize)]
pub(super) struct Day {
    #[serde(default)]
    pub(super) discussion: Discussion,
    /// 上警和退水均为密封选择，仅在收齐后改动候选名单。
    pub(super) declarations: BTreeMap<String, bool>,
    pub(super) candidates: Vec<String>,
    pub(super) runoff: bool,
    pub(super) farewells: VecDeque<String>,
    pub(super) speeches: VecDeque<Speech>,
    pub(super) speaker_order: Vec<String>,
    pub(super) speaker_index: usize,
    pub(super) ballots: BTreeMap<String, Option<String>>,
    pub(super) tallies: Vec<Tally>,
    pub(super) pk_round: u8,
    pub(super) pk_candidates: Vec<String>,
    pub(super) exiled: Option<String>,
}

/// 竞选的公开进度与票型，未产生结果时不写入当选人。
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct ElectionLog {
    pub(super) nominees: Vec<u32>,
    pub(super) withdrawn: Vec<u32>,
    pub(super) votes: Vec<Vec<Option<u32>>>,
    pub(super) elected: Option<u32>,
    pub(super) closed: bool,
}

/// 开枪后记录警徽归属和遗言，按发生先后写入当时的座号。
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum ExitNote {
    Badge { seat: u32, to: Option<u32> },
    Words { seat: u32, text: Option<String> },
}

/// 决斗失败后仍可能有放逐，警徽和遗言按各自发生的时机归档。
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Duel {
    pub(super) knight: u32,
    pub(super) target: u32,
    pub(super) hit: bool,
    pub(super) notes: Vec<ExitNote>,
}

/// 只记录已公布的结果。每轮票型按座次排列，0 表示弃票，空值表示无投票权。
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct RoundLog {
    pub(super) round: u32,
    pub(super) deaths: Vec<u32>,
    pub(super) votes: Vec<Vec<Option<u32>>>,
    pub(super) exiled: Option<u32>,
    pub(super) revealed: Option<u32>,
    pub(super) shots: Vec<(u32, Option<u32>)>,
    /// 同一天可能既有黎明开枪又有放逐开枪，按此位置拆分。
    pub(super) dawn_shots: usize,
    pub(super) peaceful_day: bool,
    pub(super) election: Option<ElectionLog>,
    pub(super) voting_sheriff: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) recommendation: Option<(u32, u32)>,
    pub(super) exploded: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) taken: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) duel: Option<Duel>,
    /// 白天唯一可能的殉情，按直接出局者、殉情者的座号记录。夜间不公开死因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) heartbreak: Option<(u32, u32)>,
    pub(super) morning: Vec<ExitNote>,
    pub(super) evening: Vec<ExitNote>,
}

/// 由宿主持久化并原样传回的完整规则数据。
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Board {
    pub(super) room_id: String,
    pub(super) config: Config,
    pub(super) seats: Vec<PlayerSeatView>,
    pub(super) roles: BTreeMap<String, Role>,
    #[serde(default)]
    pub(super) lovers: Option<[String; 2]>,
    pub(super) alive: BTreeSet<String>,
    pub(super) round: u32,
    pub(super) stage: Stage,
    pub(super) night: Night,
    pub(super) day: Day,
    pub(super) dawn_deaths: Vec<String>,
    pub(super) dawn_round: Option<u32>,
    pub(super) seer_checks: BTreeMap<String, Check>,
    pub(super) antidote: bool,
    pub(super) poison: bool,
    pub(super) last_guarded: Option<String>,
    pub(super) last_dream: Option<String>,
    pub(super) revealed_knight: Option<String>,
    pub(super) revealed_idiot: Option<String>,
    pub(super) shooter: Option<String>,
    pub(super) sheriff: Option<String>,
    pub(super) journal: Vec<RoundLog>,
}

impl Board {
    /// 建立首夜的权威状态，药水尚未使用。
    pub(super) fn new(
        room_id: String,
        config: Config,
        seats: Vec<PlayerSeatView>,
        roles: BTreeMap<String, Role>,
    ) -> Self {
        let stage = if config.cupid_mode == CupidMode::Off {
            Stage::Night
        } else {
            Stage::Matchmaking
        };
        Self {
            room_id,
            config,
            alive: roles.keys().cloned().collect(),
            seats,
            roles,
            round: 1,
            stage,
            lovers: None,
            night: Night::default(),
            day: Day::default(),
            dawn_deaths: Vec::new(),
            dawn_round: None,
            seer_checks: BTreeMap::new(),
            antidote: true,
            poison: true,
            last_guarded: None,
            last_dream: None,
            revealed_knight: None,
            revealed_idiot: None,
            shooter: None,
            sheriff: None,
            journal: Vec::new(),
        }
    }

    /// 从 ABI 数据恢复本次裁决所需的规则状态。
    pub(super) fn decode(data: Value) -> Result<Self, AbiError> {
        serde_json::from_value(data)
            .map_err(|_| AbiError::new("invalid_state", "无法读取狼人杀对局状态"))
    }

    /// 编码将由宿主提交的状态。
    pub(super) fn encode(&self) -> Result<Value, AbiError> {
        serde_json::to_value(self)
            .map_err(|_| AbiError::new("invalid_state", "无法编码狼人杀对局状态"))
    }

    /// 以入座顺序枚举仍存活的玩家。
    pub(super) fn living(&self) -> impl Iterator<Item = &str> {
        self.seats
            .iter()
            .map(|seat| seat.actor_id.as_str())
            .filter(|id| self.alive.contains(*id))
    }

    /// 判断是否仍有存活的指定角色。
    pub(super) fn living_role(&self, role: Role) -> Option<&str> {
        self.living().find(|id| self.roles[*id] == role)
    }

    /// 公开记录使用固定座号，兼容主持人占座造成的空缺。
    pub(super) fn seat_no(&self, id: &str) -> u32 {
        self.seats
            .iter()
            .find(|s| s.actor_id == id)
            .unwrap()
            .seat_no
    }

    pub(super) fn all_voters_tied(&self) -> bool {
        self.day.pk_candidates.len()
            == self.alive.len()
                - usize::from(
                    self.revealed_idiot
                        .as_ref()
                        .is_some_and(|id| self.alive.contains(id)),
                )
    }

    /// 翻牌白痴始终无票。所有有票席位都在 PK 时，允许候选人复投。
    fn can_vote(&self, actor: &str) -> bool {
        self.revealed_idiot.as_deref() != Some(actor)
            && (self.stage == Stage::DayVote
                || self.all_voters_tied()
                || !self.day.pk_candidates.iter().any(|id| id == actor))
    }

    /// 返回当前发言席，秘密行动阶段没有公开的活跃席。
    pub(super) fn active_speaker(&self) -> Option<&String> {
        match self.stage {
            Stage::Shoot => self.shooter.as_ref(),
            Stage::BadgeTransfer | Stage::SheriffOrder | Stage::SheriffSummary => {
                self.sheriff.as_ref()
            }
            Stage::Reply => self.day.discussion.question.as_ref().map(|q| &q.target),
            Stage::LastWords => self.day.farewells.front(),
            Stage::DaySpeech | Stage::Debate | Stage::DayPkSpeech | Stage::SheriffSpeech => {
                self.day.speaker_order.get(self.day.speaker_index)
            }
            _ => None,
        }
    }

    /// 判断该席是否还有需要提交的阶段动作。
    pub(super) fn must_act(&self, actor: &str) -> bool {
        if self.stage.floor() == FloorMode::Sequential {
            return self.active_speaker().is_some_and(|id| id == actor);
        }
        if !self.alive.contains(actor) {
            return false;
        }
        let role = self.roles[actor];
        match self.stage {
            Stage::Matchmaking => role == Role::Cupid,
            Stage::Night => match role {
                r if r.is_wolf() => {
                    (r.in_pack() || self.hidden_has_knife())
                        && !self.night.kills.contains_key(actor)
                }
                Role::Dreamer => self.night.dream.is_none(),
                Role::Seer => !self.night.checked,
                Role::Guard => !self.night.guard_done,
                _ => false,
            },
            Stage::NightWitch => role == Role::Witch,
            Stage::Raising => self.day.discussion.waiting(actor),
            Stage::SheriffSignup => !self.day.declarations.contains_key(actor),
            Stage::SheriffWithdraw => {
                self.day.candidates.iter().any(|id| id == actor)
                    && !self.day.declarations.contains_key(actor)
            }
            Stage::SheriffVote => {
                !self.day.candidates.iter().any(|id| id == actor)
                    && !self.day.ballots.contains_key(actor)
            }
            Stage::DayVote | Stage::DayPkVote => {
                self.can_vote(actor) && !self.day.ballots.contains_key(actor)
            }
            _ => false,
        }
    }

    /// 生成房间调度使用的阶段信息。
    pub(super) fn phase(&self) -> Phase {
        Phase {
            name: self.stage.id().into(),
            round_num: self.round,
            floor_mode: self.stage.floor(),
            active_speaker_id: self.active_speaker().cloned(),
        }
    }

    /// 判定当前存活人数是否已满足任一阵营的胜利条件。
    pub(super) fn victory(&self) -> Option<VictoryResult> {
        // 宿主会在每次行动后查询胜负，须等猎人、狼王的连锁开枪全部处理完。
        if self.shooter.is_some() {
            return None;
        }
        // 混恋在场时三方争胜，狼队不能提前屠边，好人也必须清除情侣中的狼。
        if self.mixed_pair() && self.pair_alive() {
            return self.living().all(|id| self.team(id) == "lovers").then(|| {
                self.result(
                    "lovers",
                    "lovers_survived",
                    "人狼情侣共同存活，其他阵营全部出局，第三方获胜。",
                )
            });
        }
        let wolf_alive = self.living().any(|id| self.team(id) == "werewolf");
        let villager_alive = self
            .living()
            .any(|id| self.team(id) == "good" && self.roles[id] == Role::Villager);
        let powers_alive = self
            .living()
            .any(|id| self.team(id) == "good" && self.roles[id] != Role::Villager);
        let (team, reason, summary) = match self.config.victory_mode {
            _ if !wolf_alive => ("good", "wolves_eliminated", "所有狼人出局，好人阵营获胜。"),
            VictoryMode::SlaughterSide if !villager_alive => (
                "werewolf",
                "villagers_eliminated",
                "所有村民出局，狼人阵营获胜。",
            ),
            VictoryMode::SlaughterSide if !powers_alive => (
                "werewolf",
                "powers_eliminated",
                "好人阵营的神职全部出局，狼人阵营获胜。",
            ),
            VictoryMode::EliminateAll if !villager_alive && !powers_alive => (
                "werewolf",
                "good_eliminated",
                "所有好人出局，狼人阵营获胜。",
            ),
            _ => return None,
        };
        Some(self.result(team, reason, summary))
    }

    fn result(&self, team: &str, reason: &str, summary: &str) -> VictoryResult {
        VictoryResult {
            winning_teams: vec![team.into()],
            winner_ids: self
                .seats
                .iter()
                .filter(|seat| self.team(&seat.actor_id) == team)
                .map(|seat| seat.actor_id.clone())
                .collect(),
            reason: reason.into(),
            summary: summary.into(),
        }
    }
}

/// 构造由宿主按指定范围投递的事件。
pub(super) fn event(
    kind: &str,
    actor: Option<&str>,
    payload: Value,
    visibility: VisibilityScope,
) -> NewEvent {
    NewEvent {
        event_type: kind.into(),
        actor_id: actor.map(Into::into),
        payload,
        visibility,
    }
}

/// 限定事件为单席可见。
pub(super) fn personal(actor: &str) -> VisibilityScope {
    VisibilityScope::Players {
        targets: vec![actor.into()],
    }
}

impl Board {
    pub(super) fn hidden_has_knife(&self) -> bool {
        !self.living().any(|id| self.roles[id].in_pack())
    }

    /// 明狼与隐狼互不认人。接刀后隐狼只接收自己的刀口。
    pub(super) fn living_wolves(&self) -> VisibilityScope {
        let solo = self.hidden_has_knife();
        VisibilityScope::Players {
            targets: self
                .living()
                .filter(|id| {
                    self.roles[*id].in_pack() || (solo && self.roles[*id] == Role::HiddenWolf)
                })
                .map(Into::into)
                .collect(),
        }
    }
}
