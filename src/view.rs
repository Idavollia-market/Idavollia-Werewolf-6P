//! 狼人杀权限投影与声明式界面
//!
//! 职责：
//!   1. 为玩家、观众和授权复盘裁剪角色信息与夜间数据。
//!   2. 声明椭圆桌席位、当前合法动作和按住查看的秘密抽屉。

use alloc::{format, string::String, vec, vec::Vec};
use plugin_sdk::abi::*;
use serde_json::{Value, json};

use super::{
    actions::{MAX_TEXT, MAX_WOLF_CHAT},
    state::{Board, CupidMode, Role, Stage},
};

impl Board {
    /// 固定顺序展示人数配置，避免按发牌顺序暴露身份。
    fn lineup(&self) -> String {
        use Role::*;
        [
            Werewolf,
            WolfKing,
            WhiteWolfKing,
            HiddenWolf,
            Seer,
            Witch,
            Hunter,
            Guard,
            Idiot,
            Knight,
            Dreamer,
            Cupid,
            Villager,
        ]
        .into_iter()
        .filter_map(|r| {
            let n = self.roles.values().filter(|role| **role == r).count();
            (n > 0).then(|| format!("{}×{n}", role_name(r)))
        })
        .collect::<Vec<_>>()
        .join(" · ")
    }

    /// 参战玩家须同时匹配权威席位、角色和阵营，才能接收其秘密。
    pub(super) fn player_role(&self, viewer: &ViewerContext) -> Option<Role> {
        if viewer.access != ViewerAccess::Player {
            return None;
        }
        let role = *self.roles.get(&viewer.viewer_id)?;
        (viewer.role_id.as_deref() == Some(role.id())
            && viewer.team_id.as_deref() == Some(self.team(&viewer.viewer_id)))
        .then_some(role)
    }

    /// 是否获准接收完整的主持视角。
    fn privileged(viewer: &ViewerContext) -> bool {
        matches!(
            viewer.access,
            ViewerAccess::GameMaster
                | ViewerAccess::AuthorizedSpectator
                | ViewerAccess::AuthorizedReplay
        )
    }

    /// 对其他席位统一显示夜晚，丘比特、女巫的行动阶段只发给本人和主持视角。
    pub(super) fn visible_stage(&self, viewer: &ViewerContext) -> Stage {
        if matches!(self.stage, Stage::NightWitch | Stage::Matchmaking)
            && !Self::privileged(viewer)
            && !(self.player_role(viewer).is_some() && self.must_act(&viewer.viewer_id))
        {
            Stage::Night
        } else {
            self.stage
        }
    }

    /// 对所有查看者复用同一份公开信息，省略常态空壳键，终局才增加角色表。
    pub(super) fn public_state(&self) -> Value {
        let mut public = serde_json::Map::new();
        public.insert("summary".into(), json!(self.public_summary()));
        public.insert("lineup".into(), json!(self.lineup()));
        public.insert("rules".into(), self.config.public_rules());
        if let Some(info) = self.public_discussion() {
            public.insert("discussion".into(), info);
        }
        if let Some(id) = &self.sheriff {
            public.insert("sheriff_id".into(), json!(id));
        }
        if !self.day.candidates.is_empty() {
            public.insert("sheriff_candidates".into(), json!(self.day.candidates));
            public.insert("sheriff_runoff".into(), json!(self.day.runoff));
        }
        if self.stage == Stage::DaySpeech {
            public.insert("speaker_order".into(), json!(self.day.speaker_order));
        }
        if !self.journal.is_empty() {
            public.insert("journal".into(), json!(self.journal));
        }
        if let Some(id) = &self.revealed_idiot {
            public.insert("revealed_idiot".into(), json!(id));
        }
        if let Some(id) = &self.revealed_knight {
            public.insert("revealed_knight".into(), json!(id));
        }
        public.insert("alive_ids".into(), json!(self.living().collect::<Vec<_>>()));
        if let Some(round_num) = self.dawn_round {
            public.insert(
                "last_dawn".into(),
                json!({
                    "round_num": round_num,
                    "deaths": self.dawn_deaths,
                    "peaceful": self.dawn_deaths.is_empty(),
                }),
            );
        }
        if !self.day.speeches.is_empty() {
            public.insert("dialogue_history".into(), json!(self.day.speeches));
        }
        if !self.day.tallies.is_empty() {
            public.insert("vote_tallies".into(), json!(self.day.tallies));
        }
        if matches!(
            self.discussion_origin(),
            Stage::DayPkSpeech | Stage::DayPkVote
        ) {
            public.insert("pk_candidates".into(), json!(self.day.pk_candidates));
        }
        if let Some(exiled) = &self.day.exiled {
            public.insert("exiled_id".into(), json!(exiled));
        }
        if self.stage == Stage::Finished {
            public.insert("revealed_roles".into(), json!(self.roles));
            if let Some(pair) = &self.lovers {
                public.insert("revealed_lovers".into(), json!(pair));
                public.insert("revealed_teams".into(), json!(self.teams()));
            }
            if let Some(victory) = self.victory() {
                public.insert("victory".into(), json!(victory));
            }
        }
        Value::Object(public)
    }

    /// 秘密投影，普通观众只收到空对象；未产生的夜间/查验字段省略。
    pub(super) fn private_state(&self, viewer: &ViewerContext) -> Value {
        if Self::privileged(viewer) {
            return json!({
                "roles": self.roles, "teams": self.teams(), "lovers":self.lovers, "night": self.night, "seer_checks": self.seer_checks,
                "antidote": self.antidote, "poison": self.poison, "pending_ballots": self.day.ballots,
                "last_guarded": self.last_guarded, "last_dream": self.last_dream,
            });
        }
        let Some(role) = self.player_role(viewer) else {
            return json!({});
        };
        let mut private = serde_json::Map::new();
        private.insert("role_id".into(), json!(role.id()));
        private.insert("team_id".into(), json!(self.team(&viewer.viewer_id)));
        if let Some(info) = self.own_discussion(&viewer.viewer_id) {
            private.insert("discussion".into(), info);
        }
        if let Some(info) = self.bond_info(&viewer.viewer_id) {
            private.insert("bond".into(), info);
        }
        if let Some(decision) = self.day.declarations.get(&viewer.viewer_id) {
            private.insert("own_declaration".into(), json!(decision));
        }
        if matches!(
            self.stage,
            Stage::DayVote | Stage::DayPkVote | Stage::SheriffVote
        ) && let Some(target) = self.day.ballots.get(&viewer.viewer_id)
        {
            private.insert("own_ballot".into(), json!(target));
        }
        match role {
            Role::Werewolf | Role::WolfKing | Role::WhiteWolfKing => {
                private.insert(
                    "wolf_teammates".into(),
                    json!(
                        self.roles
                            .iter()
                            .filter(|(id, role)| *id != &viewer.viewer_id && role.in_pack())
                            .map(|(id, _)| id)
                            .collect::<Vec<_>>()
                    ),
                );
                if self.alive.contains(&viewer.viewer_id) && !self.night.chat.is_empty() {
                    private.insert("dialogue_history".into(), json!(self.night.chat));
                }
                if self.alive.contains(&viewer.viewer_id) && !self.night.kills.is_empty() {
                    private.insert("wolf_intents".into(), json!(self.night.kills));
                }
            }
            Role::Seer => {
                if !self.seer_checks.is_empty() {
                    private.insert("seer_checks".into(), json!(self.seer_checks));
                }
            }
            Role::Witch => {
                private.insert("antidote".into(), json!(self.antidote));
                private.insert("poison".into(), json!(self.poison));
                if self.antidote
                    && self.stage == Stage::NightWitch
                    && self.alive.contains(&viewer.viewer_id)
                {
                    private.insert("knife_target_id".into(), json!(self.night.knife));
                }
            }
            Role::Guard => {
                if let Some(id) = &self.last_guarded {
                    private.insert("last_guarded".into(), json!(id));
                }
                if matches!(self.stage, Stage::Night | Stage::NightWitch) && self.night.guard_done {
                    private.insert("guard_target".into(), json!(self.night.guarded));
                }
            }
            Role::HiddenWolf => {
                if self.alive.contains(&viewer.viewer_id) {
                    private.insert("has_knife".into(), json!(self.hidden_has_knife()));
                    if let Some(target) = self.night.kills.get(&viewer.viewer_id) {
                        private.insert("own_knife".into(), json!(target));
                    }
                }
            }
            Role::Dreamer => {
                if let Some(id) = &self.last_dream {
                    private.insert("last_dream".into(), json!(id));
                }
                if matches!(self.stage, Stage::Night | Stage::NightWitch)
                    && let Some(id) = &self.night.dream
                {
                    private.insert("dream_target".into(), json!(id));
                }
            }
            Role::Villager | Role::Hunter | Role::Idiot | Role::Cupid | Role::Knight => {}
        }
        Value::Object(private)
    }

    /// 按当前席位创建动作、布局树与保密抽屉。
    pub(super) fn project(&self, viewer: ViewerContext) -> ProjectedView {
        let private_state = self.private_state(&viewer);
        let mut offers = Offers::default();
        if let Some(role) = self.player_role(&viewer) {
            if self.must_act(&viewer.viewer_id) {
                self.offer_actions(&viewer.viewer_id, role, &mut offers);
            }
            offers.ui.push(UiDirective::SecretDrawer {
                entries: self.secret_entries(&viewer.viewer_id, role, &private_state),
                press_to_reveal: true,
            });
        } else if Self::privileged(&viewer) {
            offers.ui.push(UiDirective::SecretDrawer {
                entries: self
                    .seats
                    .iter()
                    .map(|seat| {
                        let role = self.roles[&seat.actor_id];
                        role_entry(
                            &seat.display_name,
                            &format!(
                                "{} · {}{}",
                                role_name(role),
                                team_name(self.team(&seat.actor_id)),
                                if self.partner(&seat.actor_id).is_some() {
                                    " · 情侣"
                                } else {
                                    ""
                                }
                            ),
                            role,
                        )
                    })
                    .collect(),
                press_to_reveal: false,
            });
        }
        let public_state = self.public_state();
        offers
            .ui
            .insert(0, self.table_scene(&offers.actions, &public_state));
        let stage = self.visible_stage(&viewer);
        ProjectedView {
            room_id: self.room_id.clone(),
            viewer_id: viewer.viewer_id,
            phase: stage.id().into(),
            phase_seq: 0,
            round_num: self.round,
            floor_mode: stage.floor(),
            active_speaker_id: self.active_speaker().cloned(),
            players: self.seats.clone(),
            public_state,
            private_state,
            allowed_actions: offers.actions,
            ui_directives: offers.ui,
        }
    }

    /// 终局公开角色牌，终局前由相应权限的私密抽屉展示。
    fn table_scene(&self, offers: &[AllowedAction], public: &Value) -> UiDirective {
        let show_roles = self.stage == Stage::Finished;
        let seats = self
            .seats
            .iter()
            .map(|seat| {
                let actor = &seat.actor_id;
                let alive = self.alive.contains(actor);
                let role = show_roles.then(|| self.roles[actor]);
                let mut badges = Vec::new();
                if self.stage.speech_turn() {
                    let label = if self.active_speaker() == Some(actor) {
                        Some(match self.stage {
                            Stage::Reply => "等待回应",
                            Stage::SheriffSummary => "警长总结",
                            _ => "发言中",
                        })
                    } else if self
                        .day
                        .discussion
                        .question
                        .as_ref()
                        .is_some_and(|q| q.asker == *actor)
                    {
                        Some("正在质询")
                    } else if self.pending_speakers().contains(actor) {
                        Some("待发言")
                    } else {
                        None
                    };
                    if let Some(label) = label {
                        badges.push(TableBadge {
                            label: label.into(),
                            tone: BadgeTone::Neutral,
                        });
                    }
                }
                if self.stage == Stage::DayVote
                    && self
                        .journal
                        .last()
                        .and_then(|r| r.recommendation)
                        .is_some_and(|(_, target)| target == seat.seat_no)
                {
                    badges.push(TableBadge {
                        label: "警长归票".into(),
                        tone: BadgeTone::Neutral,
                    });
                }
                if show_roles && self.partner(actor).is_some() {
                    badges.push(TableBadge {
                        label: "情侣".into(),
                        tone: BadgeTone::Neutral,
                    });
                }
                if show_roles && self.team(actor) == "lovers" {
                    badges.push(TableBadge {
                        label: "第三方".into(),
                        tone: BadgeTone::Neutral,
                    });
                }
                if self.sheriff.as_ref() == Some(actor) {
                    badges.push(TableBadge {
                        label: "警长".into(),
                        tone: BadgeTone::Neutral,
                    });
                }
                if self.day.candidates.contains(actor) {
                    badges.push(TableBadge {
                        label: if self.day.runoff {
                            "竞选 PK"
                        } else {
                            "上警"
                        }
                        .into(),
                        tone: BadgeTone::Neutral,
                    });
                }
                if self.stage == Stage::LastWords && self.active_speaker() == Some(actor) {
                    badges.push(TableBadge {
                        label: "遗言".into(),
                        tone: BadgeTone::Neutral,
                    });
                }
                if !alive {
                    badges.push(TableBadge {
                        label: "出局".into(),
                        tone: BadgeTone::Danger,
                    });
                }
                if self.revealed_knight.as_ref() == Some(actor) {
                    badges.push(TableBadge {
                        label: "骑士 · 已决斗".into(),
                        tone: BadgeTone::Neutral,
                    });
                }
                if self.revealed_idiot.as_ref() == Some(actor) {
                    badges.push(TableBadge {
                        label: "白痴 · 无票".into(),
                        tone: BadgeTone::Neutral,
                    });
                }
                if self.shooter.as_ref() == Some(actor) {
                    badges.push(TableBadge {
                        label: "开枪".into(),
                        tone: BadgeTone::Danger,
                    });
                }
                if matches!(
                    self.discussion_origin(),
                    Stage::DayPkSpeech | Stage::DayPkVote
                ) && self.day.pk_candidates.contains(actor)
                {
                    badges.push(TableBadge {
                        label: "PK".into(),
                        tone: BadgeTone::Neutral,
                    });
                }
                let status = match (alive, role) {
                    (true, Some(role)) => format!("存活 · {}", role_name(role)),
                    (true, None) => "存活".into(),
                    (false, Some(role)) => role_name(role).into(),
                    (false, None) => String::new(),
                };
                TableSeat {
                    actor_id: actor.clone(),
                    status,
                    badges,
                    dimmed: !alive,
                    concealed: 0,
                    back_asset: None,
                    token_asset: None,
                    shown: role
                        .into_iter()
                        .map(|role| TableCard {
                            instance_id: None,
                            asset_id: format!("role-{}", role.id()),
                            alt: role_name(role).into(),
                            caption: None,
                            detail: None,
                            detail_placement: None,
                            face_down: false,
                            value: None,
                        })
                        .collect(),
                    tokens: None,
                }
            })
            .collect();
        let actions = offers
            .iter()
            .filter_map(|offer| {
                let field = ["target_id", "target_ids"]
                    .into_iter()
                    .find(|key| offer.payload_schema["properties"].get(*key).is_some())?;
                Some(TableAction::new(
                    &offer.action_type,
                    vec![TableBinding::seats(field)],
                ))
            })
            .collect();
        let night = matches!(
            self.stage,
            Stage::Matchmaking | Stage::Night | Stage::NightWitch
        );
        let caption = format!(
            "第 {} {} · 存活 {}/{}",
            self.round,
            if night { "夜" } else { "天" },
            self.alive.len(),
            self.seats.len()
        );
        let table = item(StageComponent::TableScene {
            actions,
            seats,
            zones: vec![TableZone {
                id: "cycle".into(),
                slot: TableSlot::Center,
                label: "昼夜".into(),
                count: None,
                tokens: None,
                cards: vec![TableCard {
                    instance_id: None,
                    asset_id: if night { "phase-night" } else { "phase-day" }.into(),
                    alt: caption.clone(),
                    caption: Some(caption),
                    detail: Some(format!(
                        "{}\n{}",
                        public["lineup"].as_str().unwrap_or_default(),
                        public["summary"].as_str().unwrap_or_default()
                    )),
                    detail_placement: None,
                    face_down: false,
                    value: None,
                }],
            }],
        })
        .width(fr(2))
        .min_width(500)
        .height(vh(90));
        let journal = item(StageComponent::NamedSandboxPanel {
            panel_id: "journal".into(),
        })
        .width(fr(1))
        .min_width(254)
        .max_width(368)
        .height(auto());
        layout(row([table, journal]))
    }

    fn public_summary(&self) -> String {
        let mut summary = format!("{} 人存活", self.alive.len());
        if let Some(id) = &self.sheriff {
            summary.push_str(&format!(" · 警长 {} 号", self.seat_no(id)));
        }
        match self.stage {
            Stage::SheriffSignup => summary.push_str(" · 同时选择是否上警，收齐后公布"),
            Stage::SheriffWithdraw => summary.push_str(" · 候选人同时决定是否退水"),
            Stage::SheriffVote => summary.push_str(" · 警下玩家投票，可弃票"),
            Stage::SheriffSpeech if self.day.runoff => {
                summary.push_str(" · 竞选加赛，再平票则无警长")
            }
            Stage::SheriffOrder => summary.push_str(" · 警长选择发言方向，最后总结"),
            Stage::Raising => summary.push_str(&format!(
                " · 第 {} 轮同时举手，收齐后按座次排队",
                self.day.discussion.round
            )),
            Stage::Debate => summary.push_str(&format!(
                " · 第 {} 轮辩论，额外发言剩 {} 次",
                self.day.discussion.round, self.day.discussion.remaining
            )),
            Stage::Reply => {
                if let Some(q) = &self.day.discussion.question {
                    summary.push_str(&format!(
                        " · {} 号质询 {} 号，等待回应",
                        self.seat_no(&q.asker),
                        self.seat_no(&q.target)
                    ));
                }
            }
            Stage::SheriffSummary => summary.push_str(" · 警长可建议放逐目标、仅总结或直接投票"),
            Stage::DayVote => {
                if let Some((_, target)) = self.journal.last().and_then(|r| r.recommendation) {
                    summary.push_str(&format!(" · 警长建议放逐 {target} 号，请独立投票"));
                }
            }
            Stage::BadgeTransfer => summary.push_str(" · 等待原警长移交或撕毁警徽"),
            Stage::LastWords => summary.push_str(" · 出局玩家可留遗言或跳过"),
            _ => {}
        }
        if matches!(self.stage, Stage::DayPkSpeech | Stage::DayPkVote) {
            let rule = if self.all_voters_tied() {
                "全员平票，全体有票玩家复投"
            } else {
                "仅候选人以外的有票玩家复投"
            };
            summary.push_str(&format!(" · 第 {} 次 PK，{rule}", self.day.pk_round));
        }
        if let Some(round) = self.dawn_round {
            let deaths: Vec<_> = self
                .seats
                .iter()
                .filter(|seat| self.dawn_deaths.contains(&seat.actor_id))
                .map(|seat| seat.display_name.as_str())
                .collect();
            if deaths.is_empty() {
                summary.push_str(&format!(" · 第 {round} 轮黎明：平安夜"));
            } else {
                summary.push_str(&format!(" · 第 {round} 轮黎明：{}出局", deaths.join("、")));
            }
        }
        if let Some(seat) = self
            .seats
            .iter()
            .find(|seat| self.day.exiled.as_ref() == Some(&seat.actor_id))
        {
            summary.push_str(&format!(" · 放逐：{}", seat.display_name));
        }
        if let Some(log) = self.journal.last() {
            if let Some(duel) = &log.duel {
                summary.push_str(&format!(
                    " · {} 号骑士决斗 {} 号，{}",
                    duel.knight,
                    duel.target,
                    if duel.hit {
                        "命中狼牌，目标出局"
                    } else {
                        "目标非狼，骑士出局"
                    }
                ));
            }
            if let (Some(seat), Some(target)) = (log.exploded, log.taken) {
                summary.push_str(&format!(" · {seat} 号白狼王自爆带走 {target} 号"));
            } else if let Some(seat) = log.exploded {
                summary.push_str(&format!(" · {seat} 号狼人自爆"));
            }
            if let Some((_, seat)) = log.heartbreak {
                summary.push_str(&format!(" · {seat} 号殉情出局"));
            }
            if let Some(seat) = log.revealed {
                summary.push_str(&format!(" · {seat} 号白痴翻牌，失去投票权"));
            }
            for (seat, target) in &log.shots {
                if let Some(target) = target {
                    summary.push_str(&format!(" · {seat} 号开枪，{target} 号出局"));
                } else {
                    summary.push_str(&format!(" · {seat} 号放弃开枪"));
                }
            }
        }
        if self.stage == Stage::Finished
            && let Some(victory) = self.victory()
        {
            summary.push_str(&format!(" · {}", victory.summary));
        }
        summary
    }

    fn offer_actions(&self, actor: &str, role: Role, offers: &mut Offers) {
        match self.stage {
            Stage::Matchmaking => {
                if self.config.cupid_mode == CupidMode::Mixed {
                    offers.target(
                        "cupid_link",
                        "指定一人，随机匹配人狼恋",
                        "首位情侣（可选自己）",
                        &self.seats,
                        self.living().collect(),
                        None,
                    );
                } else {
                    let choices: Vec<_> = self.seats.iter().map(|s| json!({"const":s.actor_id,"title":format!("{}号 · {}",s.seat_no,s.display_name)})).collect();
                    offers.add("cupid_link","牵线两人",json!({
                        "type":"object","required":["target_ids"],"additionalProperties":false,
                        "properties":{"target_ids":{"title":"选择两名不同玩家（可选自己）","type":"array",
                        "minItems":2,"maxItems":2,"uniqueItems":true,"items":{"type":"string","oneOf":choices}}}
                    }));
                }
                offers.empty("cupid_random", "随机牵线");
            }
            Stage::Night if role.is_wolf() => {
                let mut targets: Vec<_> = self.living().collect();
                // 按座次优先列出非队友；允许主动选择狼人，也允许配置中的空刀。
                targets.sort_by_key(|id| *id == actor || self.roles[*id].in_pack());
                offers.target(
                    "wolf_kill",
                    "提交狼刀",
                    if self.config.allow_wolf_empty_kill {
                        "袭击目标（可空刀）"
                    } else {
                        "袭击目标"
                    },
                    &self.seats,
                    targets,
                    self.config.allow_wolf_empty_kill.then_some("空刀"),
                );
                if role.in_pack() && self.wolf_chat_count(actor) < MAX_WOLF_CHAT {
                    offers.text("private_chat", "狼队密聊", "team", MAX_TEXT);
                }
            }
            Stage::Night if role == Role::Dreamer => {
                let mut targets: Vec<_> = self.living().filter(|id| *id != actor).collect();
                targets.sort_by_key(|id| Some(*id) == self.last_dream.as_deref());
                offers.target(
                    "dream",
                    "摄梦",
                    "梦游者（连续两夜选同一人将令其出局）",
                    &self.seats,
                    targets,
                    None,
                );
            }
            Stage::Night if role == Role::Guard => offers.target(
                "guard",
                "守护玩家",
                "守护目标（不可连守）",
                &self.seats,
                self.living()
                    .filter(|id| Some(*id) != self.last_guarded.as_deref())
                    .collect(),
                Some("空守"),
            ),
            Stage::Shoot => offers.target(
                "shoot",
                "决定是否开枪",
                "开枪目标",
                &self.seats,
                self.living().collect(),
                Some("放弃开枪"),
            ),
            Stage::Night => offers.target(
                "seer_check",
                "查验玩家",
                "查验目标",
                &self.seats,
                self.living().filter(|id| *id != actor).collect(),
                None,
            ),
            Stage::NightWitch => {
                let can_save = self.can_save(actor).is_ok();
                if can_save {
                    offers.empty("witch_save", "使用解药");
                }
                if self.poison {
                    let mut targets: Vec<_> = self.living().collect();
                    targets.sort_by_key(|id| *id == actor);
                    offers.target(
                        "witch_poison",
                        "使用毒药",
                        "毒杀目标",
                        &self.seats,
                        targets.clone(),
                        None,
                    );
                    if can_save && self.config.witch_allow_double_potion {
                        offers.target(
                            "witch_save_and_poison",
                            "同夜使用双药",
                            "毒杀目标",
                            &self.seats,
                            targets,
                            None,
                        );
                    }
                }
                offers.empty("witch_pass", "跳过用药");
            }
            Stage::SheriffSignup => {
                offers.empty("run_sheriff", "上警竞选");
                offers.empty("skip_sheriff", "留在警下");
            }
            Stage::SheriffWithdraw => {
                offers.empty("stay_sheriff", "继续竞选");
                offers.empty("withdraw_sheriff", "退水");
            }
            Stage::SheriffVote => offers.target(
                "sheriff_vote",
                "投警长票",
                "警长候选人",
                &self.seats,
                self.day.candidates.iter().map(String::as_str).collect(),
                Some("弃票"),
            ),
            Stage::SheriffOrder => {
                offers.empty("clockwise", "顺序发言（从下一号起）");
                offers.empty("counterclockwise", "逆序发言（从上一号起）");
            }
            Stage::BadgeTransfer => offers.target(
                "transfer_badge",
                "处理警徽",
                "接任警长",
                &self.seats,
                self.living()
                    .filter(|id| Some(*id) != self.revealed_idiot.as_deref())
                    .collect(),
                Some("撕毁警徽"),
            ),
            Stage::LastWords => {
                offers.text("last_words", "发表遗言", "turn", MAX_TEXT);
                offers.empty("skip_last_words", "跳过遗言");
            }
            Stage::Raising => {
                offers.empty("raise_hand", "我要发言");
                offers.empty("decline_hand", "本轮不发言");
                offers.empty("finish_discussion", "今天不再举手");
            }
            Stage::DaySpeech
            | Stage::DayPkSpeech
            | Stage::SheriffSpeech
            | Stage::Debate
            | Stage::Reply
            | Stage::SheriffSummary => {
                let limit = self.stage.text_limit();
                let label = match self.stage {
                    Stage::SheriffSpeech => "竞选发言",
                    Stage::DayPkSpeech => "PK 辩护",
                    Stage::Debate => "辩论发言",
                    Stage::Reply => "回应质询",
                    Stage::SheriffSummary => "仅总结",
                    _ => "发表发言",
                };
                offers.text("speak", label, "turn", limit);
                offers.empty(
                    "pass_speech",
                    if self.stage == Stage::SheriffSummary {
                        "直接投票"
                    } else {
                        "过麦"
                    },
                );
                if self.stage == Stage::SheriffSummary {
                    let targets = self.living().filter(|id| self.can_recommend(id)).collect();
                    offers.directed(
                        "recommend",
                        "归票发言",
                        "建议放逐对象",
                        &self.seats,
                        targets,
                        limit,
                    );
                } else if self.stage.can_question() {
                    let targets = self
                        .living()
                        .filter(|id| self.can_question(actor, id))
                        .collect();
                    offers.directed(
                        "challenge",
                        "点名质询",
                        "质询对象",
                        &self.seats,
                        targets,
                        super::discussion::CHALLENGE_LIMIT,
                    );
                }
                if role == Role::Knight
                    && matches!(self.stage, Stage::DaySpeech | Stage::Debate)
                    && self.revealed_knight.is_none()
                {
                    offers.target(
                        "knight_duel",
                        "亮牌决斗",
                        "选中非狼则自己出局",
                        &self.seats,
                        self.living().filter(|id| *id != actor).collect(),
                        None,
                    );
                }
                if self.can_explode(role) {
                    if role == Role::WhiteWolfKing {
                        offers.target(
                            "white_wolf_take",
                            "自爆带人",
                            "自爆并带走一名玩家",
                            &self.seats,
                            self.living().filter(|id| *id != actor).collect(),
                            None,
                        );
                    }
                    // 不通过按钮文案泄露隐狼是否仍在场。
                    let last_wolf = !self.config.hidden_wolf
                        && !self
                            .living()
                            .any(|id| id != actor && self.roles[id].is_wolf());
                    offers.empty(
                        "wolf_explode",
                        if self.team(actor) == "lovers" {
                            "自爆将带走伴侣，第三方落败"
                        } else if self.partner(actor).is_some() {
                            "自爆并带走伴侣"
                        } else if last_wolf {
                            "最后一狼，自爆将落败"
                        } else {
                            "自爆出局，结束白天"
                        },
                    );
                }
            }
            Stage::DayVote | Stage::DayPkVote => {
                let mut targets: Vec<_> = self
                    .living()
                    .filter(|id| self.valid_vote_target(id))
                    .collect();
                targets.sort_by_key(|id| *id == actor);
                offers.target(
                    "vote",
                    "提交放逐票",
                    "放逐目标（可弃票）",
                    &self.seats,
                    targets,
                    Some("弃票"),
                );
            }
            Stage::Finished => {}
        }
    }

    /// 保密抽屉只使用已经裁剪过的角色数据。
    fn secret_entries(&self, actor: &str, role: Role, private: &Value) -> Vec<SecretEntry> {
        let mut entries = alloc::vec![role_entry("身份", role_name(role), role)];
        let name = |id: &str| -> &str {
            self.seats
                .iter()
                .find(|seat| seat.actor_id == id)
                .map_or("", |seat| &seat.display_name)
        };
        if let Some(bond) = private.get("bond") {
            let people = bond["lovers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|id| *id != actor)
                .map(|id| format!("{}号 · {}", self.seat_no(id), name(id)))
                .collect::<Vec<_>>();
            entries.push(entry(
                if people.len() == 1 {
                    "你的伴侣"
                } else {
                    "你牵线的情侣"
                },
                &people.join("、"),
            ));
            entries.push(entry("胜利阵营", team_name(self.team(actor))));
            if let Some(id) = bond["cupid_id"].as_str() {
                entries.push(entry(
                    "丘比特",
                    &format!("{}号 · {}", self.seat_no(id), name(id)),
                ));
                entries.push(entry(
                    "第三方目标",
                    if self.pair_alive() {
                        "情侣都要存活，消灭第三方以外的玩家。丘比特若未自连，可出局同胜。"
                    } else {
                        "情侣已出局，第三方无法获胜。"
                    },
                ));
            } else {
                entries.push(entry(
                    "同阵营情侣",
                    "情侣一人出局，另一人殉情。各人按原阵营结算。",
                ));
            }
        }
        if let Some(info) = private.get("discussion") {
            let mut left = format!(
                "质询 {} 次 · 回应 {} 次",
                info["questions"], info["replies"]
            );
            if let Some(n) = info.get("hands_left") {
                left.push_str(&format!(" · 举手 {n} 次"));
            }
            entries.push(entry("议事剩余机会", &left));
            if let Some(choice) = info["choice"].as_str() {
                entries.push(entry(
                    "已提交，等待收齐",
                    match choice {
                        "raise" => "我要发言",
                        "finish" => "今天不再举手",
                        _ => "本轮不发言",
                    },
                ));
            }
        }
        if let Some(stay) = private.get("own_declaration").and_then(Value::as_bool) {
            entries.push(entry(
                "已提交，等待收齐",
                match (self.stage, stay) {
                    (Stage::SheriffSignup, true) => "上警",
                    (Stage::SheriffSignup, false) => "留在警下",
                    (_, true) => "继续竞选",
                    (_, false) => "退水",
                },
            ));
        }
        if let Some(vote) = private.get("own_ballot") {
            entries.push(entry(
                "本席已投，等待收齐",
                vote.as_str().map_or("弃票", name),
            ));
        }
        match role {
            Role::Werewolf | Role::WolfKing | Role::WhiteWolfKing => {
                if role == Role::WhiteWolfKing {
                    entries.push(entry(
                        "白狼王",
                        if self.config.wolf_explode {
                            "竞选、首轮、辩论、警长总结或 PK 轮到你时可自爆带人。回应质询时不可用。"
                        } else {
                            "本局禁自爆，无法带人。"
                        },
                    ));
                }
                if role == Role::WolfKing {
                    entries.push(entry(
                        "狼王",
                        "被刀、枪击或放逐可开枪，中毒、自爆或殉情不能开枪。",
                    ));
                }
                for id in private["wolf_teammates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    entries.push(entry("同为狼牌", name(id)));
                }
                for (id, target) in private["wolf_intents"].as_object().into_iter().flatten() {
                    entries.push(entry(
                        &format!("{} 的狼刀", name(id)),
                        target.as_str().map_or("空刀", name),
                    ));
                }
                for chat in private["dialogue_history"].as_array().into_iter().flatten() {
                    if let (Some(id), Some(content)) =
                        (chat["actor_id"].as_str(), chat["content"].as_str())
                    {
                        entries.push(entry(name(id), content));
                    }
                }
            }
            Role::HiddenWolf => {
                entries.push(entry(
                    "隐狼",
                    "验为非狼，与其他狼牌互不认人，不能密聊或自爆。",
                ));
                if let Some(ready) = private["has_knife"].as_bool() {
                    entries.push(entry(
                        "狼刀",
                        if ready {
                            "已接刀，每夜独自行动"
                        } else {
                            "其他狼牌全部出局后接刀"
                        },
                    ));
                }
                if let Some(target) = private.get("own_knife") {
                    entries.push(entry("已提交狼刀", target.as_str().map_or("空刀", name)));
                }
            }
            Role::Knight => entries.push(entry(
                "骑士",
                if self.revealed_knight.is_some() {
                    "本局已使用决斗。"
                } else {
                    "限一次，在首轮或举手辩论时决斗。命中狼牌令其出局并入夜，否则自己出局。"
                },
            )),
            Role::Dreamer => {
                entries.push(entry(
                    "摄梦人",
                    "每夜必选另一人，免疫刀毒。连梦同一人或你当夜出局，梦游者出局。",
                ));
                if let Some(id) = private["last_dream"].as_str() {
                    entries.push(entry(
                        "上次摄梦",
                        &format!("{}号 · {}", self.seat_no(id), name(id)),
                    ));
                }
                if let Some(id) = private["dream_target"].as_str() {
                    entries.push(entry("今晚已摄梦", name(id)));
                }
            }
            Role::Seer => {
                if self.config.hidden_wolf {
                    entries.push(entry("查验提示", "隐狼显示为非狼。"));
                }
                for (id, check) in private["seer_checks"].as_object().into_iter().flatten() {
                    let camp = if check["is_wolf"] == true {
                        "狼人"
                    } else {
                        "非狼"
                    };
                    entries.push(entry(name(id), camp));
                }
            }
            Role::Witch => {
                entries.push(entry(
                    "解药",
                    if private["antidote"] == true {
                        "可用"
                    } else {
                        "已用"
                    },
                ));
                entries.push(entry(
                    "毒药",
                    if private["poison"] == true {
                        "可用"
                    } else {
                        "已用"
                    },
                ));
                if let Some(knife) = private.get("knife_target_id") {
                    entries.push(entry("今晚刀口", knife.as_str().map_or("空刀", name)));
                }
            }
            Role::Guard => {
                entries.push(entry(
                    "守护",
                    "可自守、空守，不可连守。同守同救抵消，不能防毒。",
                ));
                if let Some(id) = private["last_guarded"].as_str() {
                    entries.push(entry("最近一次守护", name(id)));
                }
                if let Some(target) = private.get("guard_target") {
                    entries.push(entry("今晚已提交", target.as_str().map_or("空守", name)));
                }
            }
            Role::Cupid if self.lovers.is_none() => entries.push(entry(
                "首夜牵线",
                if self.config.cupid_mode == CupidMode::Mixed {
                    "指定一人，系统随机配对一名异阵营玩家。你与情侣组成第三方。"
                } else {
                    "选择两人，可选自己。连出人狼恋时，你和情侣组成第三方，否则你属于好人。"
                },
            )),
            Role::Cupid => {}
            Role::Hunter => entries.push(entry(
                "猎人",
                "被刀、放逐或中枪可开枪。中毒、殉情不能开枪。",
            )),
            Role::Idiot => entries.push(entry(
                "白痴",
                "被放逐时翻牌留场，此后能发言，不能投票或被放逐。",
            )),
            Role::Villager => {}
        }
        entries
    }
}

#[derive(Default)]
struct Offers {
    actions: Vec<AllowedAction>,
    ui: Vec<UiDirective>,
}

impl Offers {
    fn add(&mut self, kind: &str, label: &str, payload_schema: Value) {
        self.actions.push(AllowedAction {
            action_type: kind.into(),
            label: label.into(),
            payload_schema,
        });
    }

    fn empty(&mut self, kind: &str, label: &str) {
        self.add(
            kind,
            label,
            json!({"type": "object", "additionalProperties": false}),
        );
    }

    fn text(&mut self, kind: &str, label: &str, channel: &str, limit: usize) {
        self.add(kind, label, json!({
            "type": "object", "x-channel": channel, "additionalProperties": false, "required": ["content"],
            "properties": {"content": {"title": "发言内容", "type": "string", "minLength": 1, "maxLength": limit}},
        }));
    }

    // 复合动作由浮条收齐目标和正文。纯发言继续使用宿主聊天框。
    fn directed(
        &mut self,
        kind: &str,
        label: &str,
        title: &str,
        seats: &[PlayerSeatView],
        ids: Vec<&str>,
        limit: usize,
    ) {
        if ids.is_empty() {
            return;
        }
        self.target(kind, label, title, seats, ids, None);
        let schema = &mut self.actions.last_mut().unwrap().payload_schema;
        schema["required"] = json!(["target_id", "content"]);
        schema["properties"]["content"] = json!({"title":if kind=="challenge" {"质询内容"} else {"归票理由"},"type":"string","minLength":1,"maxLength":limit});
    }

    fn target(
        &mut self,
        kind: &str,
        label: &str,
        field_title: &str,
        seats: &[PlayerSeatView],
        ids: Vec<&str>,
        null_title: Option<&str>,
    ) {
        let mut choices: Vec<Value> = ids
            .iter()
            .map(|id| {
                let title = seats
                    .iter()
                    .find(|seat| seat.actor_id == *id)
                    .map_or(*id, |seat| seat.display_name.as_str());
                json!({ "const": id, "title": title })
            })
            .collect();
        if let Some(title) = null_title {
            choices.push(json!({ "const": Value::Null, "title": title }));
        }
        let mut target_schema = serde_json::Map::new();
        target_schema.insert("title".into(), json!(field_title));
        if null_title.is_none() {
            target_schema.insert("type".into(), json!("string"));
        }
        target_schema.insert("oneOf".into(), Value::Array(choices));
        self.add(
            kind,
            label,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["target_id"],
                "properties": { "target_id": Value::Object(target_schema) },
            }),
        );
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Werewolf => "狼人",
        Role::Villager => "村民",
        Role::Seer => "预言家",
        Role::Witch => "女巫",
        Role::Hunter => "猎人",
        Role::Guard => "守卫",
        Role::Idiot => "白痴",
        Role::WolfKing => "狼王",
        Role::WhiteWolfKing => "白狼王",
        Role::HiddenWolf => "隐狼",
        Role::Knight => "骑士",
        Role::Dreamer => "摄梦人",
        Role::Cupid => "丘比特",
    }
}

fn entry(label: &str, content: &str) -> SecretEntry {
    SecretEntry {
        label: label.into(),
        content: content.into(),
        asset_id: None,
    }
}

fn role_entry(label: &str, content: &str, role: Role) -> SecretEntry {
    SecretEntry {
        asset_id: Some(format!("role-{}", role.id())),
        ..entry(label, content)
    }
}

fn team_name(team: &str) -> &'static str {
    match team {
        "lovers" => "第三方",
        "werewolf" => "狼人阵营",
        _ => "好人阵营",
    }
}
