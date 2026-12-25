//! 狼人杀权威状态
//!
//! 职责：
//!   1. 定义可持久化的板子配置、席位、身份与阶段数据。
//!   2. 维护行动席位与胜负判定所使用的共享规则。

use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::String,
    vec,
    vec::Vec,
};
use plugin_sdk::abi::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 角色与阵营的固定映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Role {
    Werewolf,
    Villager,
    Seer,
    Witch,
}

impl Role {
    /// 返回引擎用于定向投递的角色标识。
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Werewolf => "werewolf",
            Self::Villager => "villager",
            Self::Seer => "seer",
            Self::Witch => "witch",
        }
    }

    /// 返回引擎用于定向投递的阵营标识。
    pub(super) fn team(self) -> &'static str {
        if self == Self::Werewolf {
            "werewolf"
        } else {
            "good"
        }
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

/// 开局时锁定的可配规则。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Config {
    pub(super) witch_allow_self_save: bool,
    pub(super) witch_allow_double_potion: bool,
    pub(super) allow_wolf_empty_kill: bool,
    victory_mode: VictoryMode,
    pub(super) max_pk_rounds: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            witch_allow_self_save: false,
            witch_allow_double_potion: false,
            allow_wolf_empty_kill: true,
            victory_mode: VictoryMode::SlaughterSide,
            max_pk_rounds: 1,
        }
    }
}

impl Config {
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
    Night,
    NightWitch,
    DaySpeech,
    DayVote,
    DayPkSpeech,
    DayPkVote,
    Finished,
}

impl Stage {
    /// 返回房间计时和客户端使用的阶段名称。
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Night => "night",
            Self::NightWitch => "night_witch",
            Self::DaySpeech => "day_speech",
            Self::DayVote => "day_vote",
            Self::DayPkSpeech => "day_pk_speech",
            Self::DayPkVote => "day_pk_vote",
            Self::Finished => "finished",
        }
    }

    /// 发言阶段逐席过麦，其余阶段收集各席独立动作。
    pub(super) fn floor(self) -> FloorMode {
        match self {
            Self::DaySpeech | Self::DayPkSpeech => FloorMode::Sequential,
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
}

/// 一次完整票型；收齐之前只存于权威状态。
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Tally {
    pub(super) pk_round: u8,
    pub(super) ballots: BTreeMap<String, Option<String>>,
}

/// 最近一轮白天的发言、PK 与票型。
#[derive(Default, Debug, Serialize, Deserialize)]
pub(super) struct Day {
    pub(super) speeches: Vec<Speech>,
    pub(super) speaker_order: Vec<String>,
    pub(super) speaker_index: usize,
    pub(super) ballots: BTreeMap<String, Option<String>>,
    pub(super) tallies: Vec<Tally>,
    pub(super) pk_round: u8,
    pub(super) pk_candidates: Vec<String>,
    pub(super) exiled: Option<String>,
}

/// 由宿主持久化并原样传回的完整规则数据。
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Board {
    pub(super) room_id: String,
    pub(super) config: Config,
    pub(super) seats: Vec<PlayerSeatView>,
    pub(super) roles: BTreeMap<String, Role>,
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
}

impl Board {
    /// 建立首夜的权威状态，药水尚未使用。
    pub(super) fn new(
        room_id: String,
        config: Config,
        seats: Vec<PlayerSeatView>,
        roles: BTreeMap<String, Role>,
    ) -> Self {
        Self {
            room_id,
            config,
            alive: roles.keys().cloned().collect(),
            seats,
            roles,
            round: 1,
            stage: Stage::Night,
            night: Night::default(),
            day: Day::default(),
            dawn_deaths: Vec::new(),
            dawn_round: None,
            seer_checks: BTreeMap::new(),
            antidote: true,
            poison: true,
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

    /// PK 优先由场外存活玩家投票，全桌平票时恢复全桌投票。
    fn can_vote(&self, actor: &str) -> bool {
        self.stage == Stage::DayVote
            || self.day.pk_candidates.len() == self.alive.len()
            || !self.day.pk_candidates.iter().any(|id| id == actor)
    }

    /// 返回当前发言席，秘密行动阶段没有公开的活跃席。
    pub(super) fn active_speaker(&self) -> Option<&String> {
        if self.stage.floor() == FloorMode::Sequential {
            self.day.speaker_order.get(self.day.speaker_index)
        } else {
            None
        }
    }

    /// 判断该席是否还有需要提交的阶段动作。
    pub(super) fn must_act(&self, actor: &str) -> bool {
        if !self.alive.contains(actor) {
            return false;
        }
        let role = self.roles[actor];
        match self.stage {
            Stage::Night => match role {
                Role::Werewolf => !self.night.kills.contains_key(actor),
                Role::Seer => !self.night.checked,
                _ => false,
            },
            Stage::NightWitch => role == Role::Witch,
            Stage::DaySpeech | Stage::DayPkSpeech => {
                self.active_speaker().is_some_and(|id| id == actor)
            }
            Stage::DayVote | Stage::DayPkVote => {
                self.can_vote(actor) && !self.day.ballots.contains_key(actor)
            }
            Stage::Finished => false,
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
        let wolf_alive = self.living_role(Role::Werewolf).is_some();
        let villager_alive = self.living_role(Role::Villager).is_some();
        let powers_alive = self
            .living()
            .any(|id| matches!(self.roles[id], Role::Seer | Role::Witch));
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
                "所有神职出局，狼人阵营获胜。",
            ),
            VictoryMode::EliminateAll if !villager_alive && !powers_alive => (
                "werewolf",
                "good_eliminated",
                "所有好人出局，狼人阵营获胜。",
            ),
            _ => return None,
        };
        Some(VictoryResult {
            winning_teams: vec![team.into()],
            winner_ids: self
                .seats
                .iter()
                .filter(|seat| self.roles[&seat.actor_id].team() == team)
                .map(|seat| seat.actor_id.clone())
                .collect(),
            reason: reason.into(),
            summary: summary.into(),
        })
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
    /// 以产生事件时仍存活的狼队成员为收件人，出局玩家保留原身份但不再接收新消息。
    pub(super) fn living_wolves(&self) -> VisibilityScope {
        VisibilityScope::Players {
            targets: self.living()
                .filter(|id| self.roles[*id] == Role::Werewolf)
                .map(Into::into)
                .collect(),
        }
    }
}
