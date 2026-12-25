//! 动作校验与对局裁决
//!
//! 职责：
//!   1. 核验行动资格和目标，并向非法动作返回可执行的纠错提示。
//!   2. 结算秘密夜间行动、逐席发言、放逐投票与有上限的平票 PK。

use alloc::{collections::BTreeSet, string::String, vec::Vec};
use plugin_sdk::{PluginRng, abi::*};
use serde_json::{Value, json};

use super::state::{Board, Check, Day, Night, Role, Speech, Stage, Tally, event, personal};

/// 发言和密聊共用的单条字符上限。
pub(super) const MAX_TEXT: usize = 256;
/// 每名狼人每夜可提交的密聊次数。
pub(super) const MAX_WOLF_CHAT: usize = 2;

/// 已经过资格、载荷和目标检查的动作。
pub(super) enum Action<'a> {
    WolfChat(&'a str),
    WolfKill(Option<&'a str>),
    SeerCheck(&'a str),
    Witch { save: bool, poison: Option<&'a str> },
    Speak(&'a str),
    Vote(Option<&'a str>),
}

/// 同一错误可返回纠错提示，也可拒绝绕开校验的执行请求。
pub(super) struct Rejection(&'static str, &'static str, &'static str);

impl Rejection {
    /// 转换为玩家及模型可接收的校验结果。
    pub(super) fn validation(self) -> ValidationResult {
        ValidationResult::Invalid {
            code: self.0.into(),
            message: self.1.into(),
            hint: Some(self.2.into()),
        }
    }

    /// 转换为直接调用执行接口时的失败响应。
    pub(super) fn abi(self) -> AbiError {
        AbiError::new(self.0, self.1)
    }
}

impl Board {
    /// 检查当前女巫是否能将解药用于今晚刀口。
    pub(super) fn can_save(&self, actor: &str) -> Result<(), Rejection> {
        if !self.antidote {
            return Err(Rejection(
                "antidote_spent",
                "解药已用完",
                "请选择毒人或跳过。",
            ));
        }
        let Some(knife) = self.night.knife.as_deref() else {
            return Err(Rejection("no_knife", "今晚没有刀口", "请选择毒人或跳过。"));
        };
        if knife == actor && !self.config.witch_allow_self_save {
            return Err(Rejection(
                "self_save_disabled",
                "本局女巫不可自救",
                "请选择毒人或跳过。",
            ));
        }
        Ok(())
    }

    /// 统计本夜该狼人已使用的密聊次数。
    pub(super) fn wolf_chat_count(&self, actor: &str) -> usize {
        self.night
            .chat
            .iter()
            .filter(|speech| speech.actor_id == actor)
            .count()
    }

    /// 检查当前白天投票阶段是否允许投给指定席位。
    pub(super) fn valid_vote_target(&self, target: &str) -> bool {
        self.alive.contains(target)
            && (self.stage == Stage::DayVote
                || self.day.pk_candidates.iter().any(|id| id == target))
    }

    /// 验证动作后提取裁决数据，视图和执行使用相同的资格规则。
    pub(super) fn parse_action<'a>(
        &self,
        actor: &str,
        action: &'a GameAction,
    ) -> Result<Action<'a>, Rejection> {
        if !self.must_act(actor) {
            return Err(Rejection(
                "not_actionable",
                "当前席位不能行动或已经提交",
                "根据最新视图等待自己的行动机会。",
            ));
        }
        let payload = &action.payload;
        let kind = action.action_type.as_str();
        match (self.stage, self.roles[actor], kind) {
            (Stage::Night, Role::Werewolf, "private_chat") => {
                if self.wolf_chat_count(actor) >= MAX_WOLF_CHAT {
                    return Err(Rejection(
                        "chat_limit",
                        "本夜狼队密聊次数已用完",
                        "请提交狼刀意向。",
                    ));
                }
                speech(payload).map(Action::WolfChat)
            }
            (Stage::Night, Role::Werewolf, "wolf_kill") => {
                let target = self.target(payload)?;
                if target.is_none() && !self.config.allow_wolf_empty_kill {
                    return Err(Rejection(
                        "empty_kill_disabled",
                        "本局不允许狼人空刀",
                        "请选择一名存活玩家。",
                    ));
                }
                Ok(Action::WolfKill(target))
            }
            (Stage::Night, Role::Seer, "seer_check") => match self.target(payload)? {
                Some(target) if target != actor => Ok(Action::SeerCheck(target)),
                _ => Err(Rejection(
                    "seer_target",
                    "查验目标须是其他存活玩家",
                    "请选择一名仍存活的其他玩家。",
                )),
            },
            (
                Stage::NightWitch,
                Role::Witch,
                "witch_pass" | "witch_save" | "witch_poison" | "witch_save_and_poison",
            ) => self.witch_action(actor, kind, payload),
            (Stage::DaySpeech | Stage::DayPkSpeech, _, "speak") => {
                speech(payload).map(Action::Speak)
            }
            (Stage::DayVote | Stage::DayPkVote, _, "vote") => {
                let target = self.target(payload)?;
                if target.is_some_and(|id| !self.valid_vote_target(id)) {
                    return Err(Rejection(
                        "pk_target",
                        "PK 票只能投给平票候选人",
                        "请选择一名平票候选人，或提交 target_id 为 null 弃票。",
                    ));
                }
                Ok(Action::Vote(target))
            }
            _ => Err(Rejection(
                "invalid_action",
                "本阶段没有该动作",
                "请从当前视图的可用动作中选择。",
            )),
        }
    }

    fn target<'a>(&self, payload: &'a Value) -> Result<Option<&'a str>, Rejection> {
        match field(payload, "target_id")? {
            Value::Null => Ok(None),
            Value::String(id) if self.alive.contains(id) => Ok(Some(id)),
            _ => Err(Rejection(
                "invalid_target",
                "行动目标须是存活席位",
                "请使用可用动作中的席位标识。",
            )),
        }
    }

    fn witch_action<'a>(
        &self,
        actor: &str,
        kind: &str,
        payload: &'a Value,
    ) -> Result<Action<'a>, Rejection> {
        let save = matches!(kind, "witch_save" | "witch_save_and_poison");
        let poison = matches!(kind, "witch_poison" | "witch_save_and_poison");
        if save && poison && !self.config.witch_allow_double_potion {
            return Err(Rejection(
                "double_potion_disabled",
                "本局禁止同夜使用双药",
                "请在救人和毒人中选择一项，或跳过。",
            ));
        }
        if save {
            self.can_save(actor)?;
        }
        let poison = if poison {
            if !self.poison {
                return Err(Rejection(
                    "poison_spent",
                    "毒药已用完",
                    "请选择救人或跳过。",
                ));
            }
            Some(self.target(payload)?.ok_or(Rejection(
                "poison_target",
                "毒药需要一名目标",
                "请选择一名存活玩家。",
            ))?)
        } else {
            if !payload.as_object().is_some_and(|object| object.is_empty()) {
                return Err(Rejection(
                    "invalid_payload",
                    "此动作不需要指定目标",
                    "请提交空对象 {}。",
                ));
            }
            None
        };
        Ok(Action::Witch { save, poison })
    }

    /// 生成只提交一次即可满足当前义务的合法超时动作。
    pub(super) fn fallback(&self, actor: &str) -> Option<GameAction> {
        if !self.must_act(actor) {
            return None;
        }
        let (kind, payload) = match self.stage {
            Stage::Night if self.roles[actor] == Role::Werewolf => (
                "wolf_kill",
                // 上轮无人出局时避免全员超时反复空刀弃票。仍允许玩家手动空刀。
                if self.config.allow_wolf_empty_kill
                    && (self.dawn_round.is_none() || !self.dawn_deaths.is_empty() || self.day.exiled.is_some())
                {
                    json!({"target_id": null})
                } else {
                    json!({"target_id": self.living().find(|id| self.roles[*id] != Role::Werewolf)})
                },
            ),
            Stage::Night => (
                "seer_check",
                json!({"target_id": self.living().find(|id| *id != actor)}),
            ),
            Stage::NightWitch => ("witch_pass", json!({})),
            Stage::DaySpeech | Stage::DayPkSpeech => ("speak", json!({"content": "过麦。"})),
            Stage::DayVote | Stage::DayPkVote => ("vote", json!({"target_id": null})),
            Stage::Finished => return None,
        };
        Some(GameAction {
            action_type: kind.into(),
            payload,
            client_req_id: None,
            expected_phase_seq: None,
        })
    }

    /// 应用已核验动作；夜间行动收齐前维持同一阶段。
    pub(super) fn apply(
        &mut self,
        actor: &str,
        action: Action<'_>,
        rng: &mut impl PluginRng,
        events: &mut Vec<NewEvent>,
    ) -> Result<(), AbiError> {
        match action {
            Action::WolfChat(content) => {
                self.night.chat.push(Speech {
                    actor_id: actor.into(),
                    content: content.into(),
                });
                events.push(event(
                    "wolf_chat",
                    Some(actor),
                    json!({"content": content}),
                    self.living_wolves(),
                ));
            }
            Action::WolfKill(target) => {
                self.night
                    .kills
                    .insert(actor.into(), target.map(Into::into));
                events.push(event(
                    "wolf_intent",
                    Some(actor),
                    json!({"target_id": target}),
                    self.living_wolves(),
                ));
                self.complete_night(rng, events);
            }
            Action::SeerCheck(target) => {
                let check = Check {
                    round_num: self.round,
                    is_wolf: self.roles[target] == Role::Werewolf,
                };
                events.push(event("seer_result", Some(actor), json!({
                        "target_id": target, "round_num": check.round_num, "is_wolf": check.is_wolf,
                }), personal(actor)));
                self.seer_checks.insert(target.into(), check);
                self.night.checked = true;
                self.complete_night(rng, events);
            }
            Action::Witch { save, poison } => {
                self.antidote &= !save;
                self.poison &= poison.is_none();
                self.dawn(save, poison, events);
            }
            Action::Speak(content) => {
                self.day.speeches.push(Speech {
                    actor_id: actor.into(),
                    content: content.into(),
                });
                events.push(event(
                    "player_spoke",
                    Some(actor),
                    json!({"content": content}),
                    VisibilityScope::Public,
                ));
                self.day.speaker_index += 1;
                if self.active_speaker().is_none() {
                    self.stage = if self.stage == Stage::DaySpeech {
                        Stage::DayVote
                    } else {
                        Stage::DayPkVote
                    };
                }
            }
            Action::Vote(target) => {
                self.day
                    .ballots
                    .insert(actor.into(), target.map(Into::into));
                if !self.living().any(|id| self.must_act(id)) {
                    self.complete_vote(events)?;
                }
            }
        }
        Ok(())
    }

    /// 所有并发义务收齐后，优先采用非空刀，两个不同目标才消耗随机数。
    fn complete_night(&mut self, rng: &mut impl PluginRng, events: &mut Vec<NewEvent>) {
        if self.living().any(|id| self.must_act(id)) {
            return;
        }
        let targets: BTreeSet<_> = self.night.kills.values().flatten().collect();
        let index = if targets.len() > 1 {
            rng.gen_range_usize(0..targets.len())
        } else {
            0
        };
        self.night.knife = targets.into_iter().nth(index).cloned();
        if let Some(witch) = self.living_role(Role::Witch) {
            if self.antidote {
                events.push(event(
                    "witch_knife",
                    None,
                    json!({"target_id": self.night.knife}),
                    personal(witch),
                ));
            }
            self.stage = Stage::NightWitch;
        } else {
            self.dawn(false, None, events);
        }
    }

    /// 按座次公布去重后的死者，输出内容与实际死因无关。
    fn dawn(&mut self, save: bool, poison: Option<&str>, events: &mut Vec<NewEvent>) {
        let knife = self.night.knife.as_deref().filter(|_| !save);
        self.dawn_deaths = self
            .living()
            .filter(|id| Some(*id) == knife || Some(*id) == poison)
            .map(Into::into)
            .collect();
        self.dawn_round = Some(self.round);
        for id in &self.dawn_deaths {
            self.alive.remove(id);
        }
        events.push(event("dawn", None, json!({
            "round_num": self.round, "deaths": self.dawn_deaths, "peaceful": self.dawn_deaths.is_empty(),
        }), VisibilityScope::Public));
        self.night.knife = None;
        self.day = Day::default();
        if self.finish_if_won(events) {
            return;
        }
        let start = self
            .dawn_deaths
            .first()
            .and_then(|first| {
                self.seats
                    .iter()
                    .position(|seat| &seat.actor_id == first)
                    .map(|position| position + 1)
            })
            .unwrap_or((self.round as usize - 1) % self.seats.len());
        self.day.speaker_order = self
            .seats
            .iter()
            .cycle()
            .skip(start)
            .take(self.seats.len())
            .filter(|seat| self.alive.contains(&seat.actor_id))
            .map(|seat| seat.actor_id.clone())
            .collect();
        self.stage = Stage::DaySpeech;
    }

    /// 公布完整票型，根据最高票结果放逐、开启 PK 或结束平安日。
    fn complete_vote(&mut self, events: &mut Vec<NewEvent>) -> Result<(), AbiError> {
        let mut counts = alloc::collections::BTreeMap::<&str, usize>::new();
        let ballots = core::mem::take(&mut self.day.ballots);
        for target in ballots.values().flatten() {
            *counts.entry(target).or_default() += 1;
        }
        let high = counts.values().max();
        let leaders: Vec<String> = self
            .living()
            .filter(|id| high.is_some() && counts.get(id) == high)
            .map(Into::into)
            .collect();
        let tally = Tally {
            pk_round: self.day.pk_round,
            ballots,
        };
        events.push(event(
            "vote_tally",
            None,
            json!(tally),
            VisibilityScope::Public,
        ));
        self.day.tallies.push(tally);
        match leaders.as_slice() {
            [id] => {
                self.alive.remove(id);
                self.day.exiled = Some(id.clone());
                events.push(event(
                    "player_exiled",
                    None,
                    json!({"target_id": id}),
                    VisibilityScope::Public,
                ));
                if self.finish_if_won(events) {
                    return Ok(());
                }
            }
            [_, _, ..] if self.day.pk_round < self.config.max_pk_rounds => {
                self.day.pk_round += 1;
                self.day.speaker_order.clone_from(&leaders);
                self.day.speaker_index = 0;
                self.day.pk_candidates = leaders;
                self.stage = Stage::DayPkSpeech;
                return Ok(());
            }
            _ => events.push(event(
                "peaceful_day",
                None,
                json!({"round_num": self.round}),
                VisibilityScope::Public,
            )),
        }
        self.round = self
            .round
            .checked_add(1)
            .ok_or_else(|| AbiError::new("round_overflow", "对局轮次超出范围"))?;
        self.stage = Stage::Night;
        self.night = Night::default();
        events.push(event(
            "night_started",
            None,
            json!({"round_num": self.round}),
            VisibilityScope::Public,
        ));
        Ok(())
    }

    /// 胜负确定后关闭行动，并在公开终局事件中揭晓身份。
    fn finish_if_won(&mut self, events: &mut Vec<NewEvent>) -> bool {
        if self.victory().is_none() {
            return false;
        }
        self.stage = Stage::Finished;
        events.push(event(
            "roles_revealed",
            None,
            json!({"roles": self.roles}),
            VisibilityScope::Public,
        ));
        true
    }
}

fn field<'a>(payload: &'a Value, name: &str) -> Result<&'a Value, Rejection> {
    payload
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get(name))
        .ok_or(Rejection(
            "invalid_payload",
            "动作载荷字段有误",
            "请按当前动作的 Schema 提交所需字段。",
        ))
}

fn speech(payload: &Value) -> Result<&str, Rejection> {
    field(payload, "content")?
        .as_str()
        .filter(|text| !text.trim().is_empty() && text.chars().count() <= MAX_TEXT)
        .ok_or(Rejection(
            "invalid_speech",
            "发言长度须为 1 到 256 字，且不能只有空白",
            "请提交非空的简短发言。",
        ))
}
