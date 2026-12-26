//! 动作校验与对局裁决
//!
//! 职责：
//!   1. 核验行动资格和目标，并向非法动作返回可执行的纠错提示。
//!   2. 结算秘密夜间行动、逐席发言、放逐投票与有上限的平票 PK。

use super::discussion::Hand;
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use plugin_sdk::{PluginRng, abi::*};
use serde_json::{Value, json};

use super::state::{
    Board, Check, CupidMode, Day, LastWords, Night, Role, RoundLog, Speech, Stage, Tally, event,
    personal,
};

/// 遗言和密聊共用的单条字符上限。
pub(super) const MAX_TEXT: usize = 256;
/// 每名狼人每夜可提交的密聊次数。
pub(super) const MAX_WOLF_CHAT: usize = 2;

/// 已经过资格、载荷和目标检查的动作。
pub(super) enum Action<'a> {
    Matchmake(Vec<&'a str>),
    WolfChat(&'a str),
    WolfKill(Option<&'a str>),
    SeerCheck(&'a str),
    Guard(Option<&'a str>),
    Shoot(Option<&'a str>),
    Declare(bool),
    SheriffVote(Option<&'a str>),
    Order(bool),
    Transfer(Option<&'a str>),
    Explode(Option<&'a str>),
    Duel(&'a str),
    Dream(&'a str),
    Farewell(Option<&'a str>),
    Witch { save: bool, poison: Option<&'a str> },
    Speak(Option<&'a str>, Option<&'a str>),
    Hand(Hand),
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
            && self.revealed_idiot.as_deref() != Some(target)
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
            (Stage::Matchmaking, Role::Cupid, "cupid_random") => {
                empty(payload)?;
                Ok(Action::Matchmake(Vec::new()))
            }
            (Stage::Matchmaking, Role::Cupid, "cupid_link") => {
                let error = Rejection(
                    "invalid_pair",
                    "牵线目标有误",
                    "自由牵线选两名不同玩家，人狼恋选一名玩家。可选自己。",
                );
                let targets = if self.config.cupid_mode == CupidMode::Mixed {
                    self.target(payload)?.map(|id| alloc::vec![id])
                } else {
                    field(payload, "target_ids")?.as_array().and_then(|ids| {
                        let [a, b] = ids.as_slice() else { return None };
                        let (a, b) = (a.as_str()?, b.as_str()?);
                        (a != b && self.alive.contains(a) && self.alive.contains(b))
                            .then(|| alloc::vec![a, b])
                    })
                };
                Ok(Action::Matchmake(targets.ok_or(error)?))
            }
            (Stage::SheriffSignup, _, "run_sheriff" | "skip_sheriff")
            | (Stage::SheriffWithdraw, _, "stay_sheriff" | "withdraw_sheriff") => {
                empty(payload)?;
                Ok(Action::Declare(matches!(
                    kind,
                    "run_sheriff" | "stay_sheriff"
                )))
            }
            (Stage::SheriffVote, _, "sheriff_vote") => {
                let target = self.target(payload)?;
                if target.is_some_and(|id| !self.day.candidates.iter().any(|c| c == id)) {
                    return Err(Rejection(
                        "not_candidate",
                        "该席不在本轮竞选名单中",
                        "请选择在竞选的候选人，或弃票。",
                    ));
                }
                Ok(Action::SheriffVote(target))
            }
            (Stage::SheriffOrder, _, "clockwise" | "counterclockwise") => {
                empty(payload)?;
                Ok(Action::Order(kind == "clockwise"))
            }
            (Stage::BadgeTransfer, _, "transfer_badge") => {
                let target = self.target(payload)?;
                if target.is_some() && target == self.revealed_idiot.as_deref() {
                    return Err(Rejection(
                        "ineligible_sheriff",
                        "翻牌白痴不能接警徽",
                        "请选择其他存活玩家或撕毁警徽。",
                    ));
                }
                Ok(Action::Transfer(target))
            }
            (Stage::LastWords, _, "last_words") => {
                speech(payload).map(|s| Action::Farewell(Some(s)))
            }
            (Stage::LastWords, _, "skip_last_words") => {
                empty(payload)?;
                Ok(Action::Farewell(None))
            }
            (_, role, "wolf_explode") if self.can_explode(role) => {
                empty(payload)?;
                Ok(Action::Explode(None))
            }
            (_, Role::WhiteWolfKing, "white_wolf_take")
                if self.can_explode(Role::WhiteWolfKing) =>
            {
                Ok(Action::Explode(Some(self.other(actor, payload)?)))
            }
            (Stage::DaySpeech | Stage::Debate, Role::Knight, "knight_duel")
                if self.revealed_knight.is_none() =>
            {
                Ok(Action::Duel(self.other(actor, payload)?))
            }
            (Stage::Night, Role::Dreamer, "dream") => {
                Ok(Action::Dream(self.other(actor, payload)?))
            }
            (Stage::Night, role, "private_chat") if role.in_pack() => {
                if self.wolf_chat_count(actor) >= MAX_WOLF_CHAT {
                    return Err(Rejection(
                        "chat_limit",
                        "本夜狼队密聊次数已用完",
                        "请提交狼刀意向。",
                    ));
                }
                speech(payload).map(Action::WolfChat)
            }
            (Stage::Night, role, "wolf_kill") if role.is_wolf() => {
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
            (Stage::Night, Role::Guard, "guard") => {
                let target = self.target(payload)?;
                if target.is_some() && target == self.last_guarded.as_deref() {
                    return Err(Rejection(
                        "repeat_guard",
                        "不能连续两夜守护同一人",
                        "请选择另一名存活玩家或空守。",
                    ));
                }
                Ok(Action::Guard(target))
            }
            (Stage::Shoot, Role::Hunter | Role::WolfKing, "shoot") => {
                Ok(Action::Shoot(self.target(payload)?))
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
            (Stage::Raising, _, "raise_hand" | "decline_hand" | "finish_discussion") => {
                empty(payload)?;
                Ok(Action::Hand(match kind {
                    "raise_hand" => Hand::Raise,
                    "decline_hand" => Hand::Decline,
                    _ => Hand::Finish,
                }))
            }
            (stage, _, "challenge") if stage.can_question() => {
                let (target, text) = directed(payload, super::discussion::CHALLENGE_LIMIT)?;
                if !self.can_question(actor, target) {
                    return Err(Rejection(
                        "invalid_challenge",
                        "当前不能质询该玩家",
                        "请检查候选范围和剩余额度，或选择正常发言。",
                    ));
                }
                Ok(Action::Speak(Some(text), Some(target)))
            }
            (Stage::SheriffSummary, _, "recommend") => {
                let (target, text) = directed(payload, self.stage.text_limit())?;
                if !self.can_recommend(target) {
                    return Err(Rejection(
                        "invalid_recommendation",
                        "归票对象不可被放逐",
                        "请选择未翻牌的存活玩家或仅总结。",
                    ));
                }
                Ok(Action::Speak(Some(text), Some(target)))
            }
            (stage, _, "speak") if stage.speech_turn() => Ok(Action::Speak(
                Some(check_text(field(payload, "content")?, stage.text_limit())?),
                None,
            )),
            (stage, _, "pass_speech") if stage.speech_turn() => {
                empty(payload)?;
                Ok(Action::Speak(None, None))
            }
            (Stage::DayVote | Stage::DayPkVote, _, "vote") => {
                let target = self.target(payload)?;
                if target.is_some_and(|id| !self.valid_vote_target(id)) {
                    return Err(Rejection(
                        "pk_target",
                        "不能投给翻牌白痴或 PK 范围外的席位",
                        "请选择当前候选人，或提交 target_id 为 null 弃票。",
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

    fn other<'a>(&self, actor: &str, payload: &'a Value) -> Result<&'a str, Rejection> {
        self.target(payload)?
            .filter(|id| *id != actor)
            .ok_or(Rejection(
                "other_target",
                "目标必须是其他存活玩家",
                "请指定自己以外的一名存活玩家。",
            ))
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
            empty(payload)?;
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
            Stage::Matchmaking => ("cupid_random", json!({})),
            Stage::Night if self.roles[actor].is_wolf() => (
                "wolf_kill",
                // 上轮无人出局时避免全员超时反复空刀弃票。仍允许玩家手动空刀。
                if self.config.allow_wolf_empty_kill
                    && (self.dawn_round.is_none()
                        || !self.dawn_deaths.is_empty()
                        || self.day.exiled.is_some())
                {
                    json!({"target_id": null})
                } else {
                    // 混恋中的狼已知第三方同伴，超时也不自动刀伴侣或丘比特。
                    let target = if self.team(actor) == "lovers" {
                        self.living().find(|id| self.team(id) != "lovers")
                    } else {
                        self.living()
                            .find(|id| *id != actor && !self.roles[*id].in_pack())
                    };
                    json!({"target_id": target})
                },
            ),
            Stage::Night if self.roles[actor] == Role::Guard => {
                ("guard", json!({"target_id": null}))
            }
            Stage::Night if self.roles[actor] == Role::Dreamer => (
                "dream",
                json!({"target_id":self.living().filter(|id| *id != actor)
                    .min_by_key(|id| Some(*id) == self.last_dream.as_deref())}),
            ),
            Stage::Shoot => ("shoot", json!({"target_id": null})),
            Stage::Night => (
                "seer_check",
                json!({"target_id": self.living().find(|id| *id != actor)}),
            ),
            Stage::NightWitch => ("witch_pass", json!({})),
            Stage::SheriffSignup => ("skip_sheriff", json!({})),
            Stage::SheriffWithdraw => ("stay_sheriff", json!({})),
            Stage::SheriffVote => ("sheriff_vote", json!({"target_id":null})),
            Stage::SheriffOrder => ("clockwise", json!({})),
            Stage::BadgeTransfer => ("transfer_badge", json!({"target_id":null})),
            Stage::LastWords => ("skip_last_words", json!({})),
            Stage::Raising => ("decline_hand", json!({})),
            Stage::DaySpeech
            | Stage::DayPkSpeech
            | Stage::SheriffSpeech
            | Stage::Debate
            | Stage::Reply
            | Stage::SheriffSummary => ("pass_speech", json!({})),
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
            Action::Matchmake(choices) => self.matchmake(&choices, rng, events),
            Action::Declare(stay) => self.declare(actor, stay, events),
            Action::SheriffVote(target) => self.sheriff_vote(actor, target, events),
            Action::Order(clockwise) => self.order_speeches(actor, clockwise, events),
            Action::Transfer(target) => {
                self.move_badge(target, events);
                self.after_deaths(events)?;
            }
            Action::Farewell(text) => {
                self.farewell(actor, text, events);
                self.after_deaths(events)?;
            }
            Action::Explode(target) => self.explode(actor, target, events)?,
            Action::Duel(target) => self.duel(actor, target, events)?,
            Action::Dream(target) => {
                self.night.dream = Some(target.into());
                events.push(event(
                    "dream_choice",
                    Some(actor),
                    json!({"target_id":target}),
                    personal(actor),
                ));
                self.complete_night(rng, events)?;
            }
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
                self.complete_night(rng, events)?;
            }
            Action::Guard(target) => {
                self.night.guarded = target.map(Into::into);
                self.night.guard_done = true;
                events.push(event(
                    "guard_choice",
                    Some(actor),
                    json!({"target_id":target}),
                    personal(actor),
                ));
                self.complete_night(rng, events)?;
            }
            Action::Shoot(target) => {
                self.shooter = None;
                let shot = (self.seat_no(actor), target.map(|id| self.seat_no(id)));
                self.log().shots.push(shot);
                if self.day.exiled.is_none() {
                    self.log().dawn_shots += 1;
                }
                events.push(event(
                    "shot",
                    Some(actor),
                    json!({"target_id":target}),
                    VisibilityScope::Public,
                ));
                if let Some(id) = target {
                    self.alive.remove(id);
                    if self.config.last_words == LastWords::All {
                        self.day.farewells.push_back(id.into());
                    }
                    self.heartbreak(id, events);
                    if self.offer_shot(id) {
                        return Ok(());
                    }
                }
                self.after_deaths(events)?;
            }
            Action::SeerCheck(target) => {
                let check = Check {
                    round_num: self.round,
                    is_wolf: self.roles[target].in_pack(),
                };
                events.push(event("seer_result", Some(actor), json!({
                        "target_id": target, "round_num": check.round_num, "is_wolf": check.is_wolf,
                }), personal(actor)));
                self.seer_checks.insert(target.into(), check);
                self.night.checked = true;
                self.complete_night(rng, events)?;
            }
            Action::Witch { save, poison } => {
                self.antidote &= !save;
                self.poison &= poison.is_none();
                self.dawn(save, poison, events)?;
            }
            Action::Hand(hand) => self.collect_hand(actor, hand, events),
            Action::Speak(text, target) => self.discuss(actor, text, target, events),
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

    /// 空刀不参与计数。按非空票的相对多数定刀，仅最高票并列时使用宿主随机流。
    fn complete_night(
        &mut self,
        rng: &mut impl PluginRng,
        events: &mut Vec<NewEvent>,
    ) -> Result<(), AbiError> {
        if self.living().any(|id| self.must_act(id)) {
            return Ok(());
        }
        let mut counts = BTreeMap::<&String, usize>::new();
        for target in self.night.kills.values().flatten() {
            *counts.entry(target).or_default() += 1;
        }
        let high = counts.values().copied().max();
        let targets: Vec<_> = counts
            .into_iter()
            .filter_map(|(id, n)| (Some(n) == high).then_some(id))
            .collect();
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
            self.dawn(false, None, events)?;
        }
        Ok(())
    }

    /// 按座次公布去重后的死者，输出内容与实际死因无关。
    fn dawn(
        &mut self,
        save: bool,
        poison: Option<&str>,
        events: &mut Vec<NewEvent>,
    ) -> Result<(), AbiError> {
        // 梦游免疫刀、毒，包括守救抵消后的刀。已提交的药水照常消耗。
        let dream = self.night.dream.as_deref();
        let poison = poison.filter(|id| Some(*id) != dream);
        let knife = self
            .night
            .knife
            .as_deref()
            .filter(|id| Some(*id) != dream)
            .filter(|id| save == (Some(*id) == self.night.guarded.as_deref()));
        // 先看摄梦人是否因刀、毒或伴侣出局，再加入连梦或随梦出局者及其伴侣。
        let direct = |id: &str| Some(id) == knife || Some(id) == poison;
        let dream_death = dream.filter(|target| {
            Some(*target) == self.last_dream.as_deref()
                || self
                    .living_role(Role::Dreamer)
                    .is_some_and(|id| direct(id) || self.partner(id).is_some_and(direct))
        });
        self.last_guarded.clone_from(&self.night.guarded);
        self.last_dream.clone_from(&self.night.dream);
        self.dawn_deaths = self
            .living()
            .filter(|id| {
                let killed = |who: &str| direct(who) || Some(who) == dream_death;
                killed(id) || self.partner(id).is_some_and(killed)
            })
            .map(Into::into)
            .collect();
        // 守护或解救成功后因伴侣中毒而殉情，不能按原刀口开枪。
        let shooter = knife.filter(|id| Some(*id) != poison).map(String::from);
        self.night.knife = None;
        self.dawn_round = Some(self.round);
        if self.journal.len() >= 16 {
            self.journal.remove(0);
        }
        self.journal.push(RoundLog {
            round: self.round,
            deaths: self.dawn_deaths.iter().map(|id| self.seat_no(id)).collect(),
            ..RoundLog::default()
        });
        for id in &self.dawn_deaths {
            self.alive.remove(id);
        }
        events.push(event("dawn", None, json!({
            "round_num": self.round, "deaths": self.dawn_deaths, "peaceful": self.dawn_deaths.is_empty(),
        }), VisibilityScope::Public));
        self.day = Day::default();
        if self.config.last_words == LastWords::All
            || (self.round == 1 && self.config.last_words == LastWords::Standard)
        {
            self.day.farewells.extend(self.dawn_deaths.iter().cloned());
        }
        if shooter.is_some_and(|id| self.offer_shot(&id)) {
            return Ok(());
        }
        self.after_deaths(events)
    }

    /// 仅被刀、放逐或枪击的猎人和狼王获得一次响应，处理完再判断胜负。
    fn offer_shot(&mut self, id: &str) -> bool {
        if !self.roles[id].can_shoot() || self.alive.is_empty() {
            return false;
        }
        self.shooter = Some(id.into());
        self.stage = Stage::Shoot;
        true
    }

    pub(super) fn log(&mut self) -> &mut RoundLog {
        self.journal.last_mut().expect("每次天亮先创建公开记录")
    }

    pub(super) fn start_speeches(&mut self) {
        if self.sheriff.is_some() {
            self.stage = Stage::SheriffOrder;
            return;
        }
        self.day.speaker_index = 0;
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
        self.begin_discussion();
    }

    /// 按固定席位生成公开票型，半票作为最小整数单位。
    pub(super) fn tally(&self, sheriff: Option<&str>) -> (Vec<Option<u32>>, Vec<String>) {
        let ballots = &self.day.ballots;
        let row = self
            .seats
            .iter()
            .map(|seat| {
                ballots
                    .get(&seat.actor_id)
                    .map(|target| target.as_deref().map_or(0, |id| self.seat_no(id)))
            })
            .collect();
        let mut counts = BTreeMap::<&str, usize>::new();
        for (actor, target) in ballots {
            if let Some(id) = target {
                *counts.entry(id).or_default() += if Some(actor.as_str()) == sheriff {
                    3
                } else {
                    2
                };
            }
        }
        let high = counts.values().max();
        let leaders: Vec<String> = self
            .living()
            .filter(|id| high.is_some() && counts.get(id) == high)
            .map(Into::into)
            .collect();
        (row, leaders)
    }

    /// 公布完整票型，根据最高票结果放逐、开启 PK 或结束平安日。
    fn complete_vote(&mut self, events: &mut Vec<NewEvent>) -> Result<(), AbiError> {
        let (row, leaders) = self.tally(self.sheriff.as_deref());
        self.log().voting_sheriff = self.sheriff.as_deref().map(|id| self.seat_no(id));
        self.log().votes.push(row);
        let tally = Tally {
            pk_round: self.day.pk_round,
            ballots: core::mem::take(&mut self.day.ballots),
            sheriff_id: self.sheriff.clone(),
        };
        events.push(event(
            "vote_tally",
            None,
            json!(tally),
            VisibilityScope::Public,
        ));
        self.day.tallies.push(tally);
        match leaders.as_slice() {
            [id] if self.roles[id] == Role::Idiot => {
                self.revealed_idiot = Some(id.clone());
                self.log().revealed = Some(self.seat_no(id));
                if self.sheriff.as_ref() == Some(id) {
                    self.move_badge(None, events);
                }
                events.push(event(
                    "idiot_revealed",
                    None,
                    json!({"target_id":id}),
                    VisibilityScope::Public,
                ));
            }
            [id] => {
                self.alive.remove(id);
                self.day.exiled = Some(id.clone());
                if self.config.last_words != LastWords::Off {
                    self.day.farewells.push_back(id.clone());
                }
                self.log().exiled = Some(self.seat_no(id));
                events.push(event(
                    "player_exiled",
                    None,
                    json!({"target_id": id}),
                    VisibilityScope::Public,
                ));
                self.heartbreak(id, events);
                if self.offer_shot(id) {
                    return Ok(());
                }
                return self.after_deaths(events);
            }
            [_, _, ..] if self.day.pk_round < self.config.max_pk_rounds => {
                self.day.pk_round += 1;
                self.day.discussion = Default::default();
                self.day.speaker_order.clone_from(&leaders);
                self.day.speaker_index = 0;
                self.day.pk_candidates = leaders;
                self.stage = Stage::DayPkSpeech;
                return Ok(());
            }
            _ => {
                self.log().peaceful_day = true;
                events.push(event(
                    "peaceful_day",
                    None,
                    json!({"round_num": self.round}),
                    VisibilityScope::Public,
                ));
            }
        }
        self.next_night(events)
    }

    pub(super) fn next_night(&mut self, events: &mut Vec<NewEvent>) -> Result<(), AbiError> {
        if self.finish_if_won(events) {
            return Ok(());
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
    pub(super) fn finish_if_won(&mut self, events: &mut Vec<NewEvent>) -> bool {
        if self.victory().is_none() {
            return false;
        }
        self.stage = Stage::Finished;
        events.push(event(
            "roles_revealed",
            None,
            json!({"roles": self.roles, "lovers":self.lovers, "teams":self.teams()}),
            VisibilityScope::Public,
        ));
        true
    }
}

fn empty(payload: &Value) -> Result<(), Rejection> {
    if payload.as_object().is_some_and(|object| object.is_empty()) {
        Ok(())
    } else {
        Err(Rejection(
            "invalid_payload",
            "此动作不需要指定目标",
            "请提交空对象 {}。",
        ))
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
    check_text(field(payload, "content")?, MAX_TEXT)
}

fn directed(payload: &Value, limit: usize) -> Result<(&str, &str), Rejection> {
    let err = Rejection(
        "invalid_payload",
        "请指定对象并填写发言",
        "仅提交 target_id 和 content。",
    );
    let Some(id) = payload["target_id"].as_str() else {
        return Err(err);
    };
    if !payload
        .as_object()
        .is_some_and(|o| o.len() == 2 && o.contains_key("content"))
    {
        return Err(err);
    }
    Ok((id, check_text(&payload["content"], limit)?))
}

fn check_text(value: &Value, limit: usize) -> Result<&str, Rejection> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty() && text.chars().count() <= limit)
        .ok_or(Rejection(
            "invalid_speech",
            "发言不能为空或超出本阶段字数上限",
            "请提交非空的简短发言。",
        ))
}
