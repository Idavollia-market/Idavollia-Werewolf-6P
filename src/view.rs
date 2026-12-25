//! 狼人杀权限投影与声明式界面
//!
//! 职责：
//!   1. 为玩家、观众和授权复盘裁剪角色信息与夜间数据。
//!   2. 声明椭圆桌席位、当前合法动作和按住查看的秘密抽屉。

use alloc::{format, string::String, vec::Vec};
use plugin_sdk::abi::*;
use serde_json::{Value, json};

use super::{
    actions::{MAX_TEXT, MAX_WOLF_CHAT},
    state::{Board, Role, Stage},
};

impl Board {
    /// 参战玩家须同时匹配权威席位、角色和阵营，才能接收其秘密。
    pub(super) fn player_role(&self, viewer: &ViewerContext) -> Option<Role> {
        if viewer.access != ViewerAccess::Player {
            return None;
        }
        let role = *self.roles.get(&viewer.viewer_id)?;
        (viewer.role_id.as_deref() == Some(role.id())
            && viewer.team_id.as_deref() == Some(role.team()))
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

    /// 对其他席位统一显示夜晚，女巫行动资格只发给本人。
    pub(super) fn visible_stage(&self, viewer: &ViewerContext) -> Stage {
        if self.stage == Stage::NightWitch
            && !Self::privileged(viewer)
            && !(self.player_role(viewer) == Some(Role::Witch)
                && self.alive.contains(&viewer.viewer_id))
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
        if !self.day.pk_candidates.is_empty() {
            public.insert("pk_candidates".into(), json!(self.day.pk_candidates));
        }
        if let Some(exiled) = &self.day.exiled {
            public.insert("exiled_id".into(), json!(exiled));
        }
        if self.stage == Stage::Finished {
            public.insert("revealed_roles".into(), json!(self.roles));
            if let Some(victory) = self.victory() {
                public.insert("victory".into(), json!(victory));
            }
        }
        Value::Object(public)
    }

    /// 秘密投影，普通观众只收到空对象；未产生的夜间/查验字段省略。
    pub(super) fn private_state(&self, viewer: &ViewerContext) -> Value {
        if Self::privileged(viewer) {
            let teams = self
                .roles
                .iter()
                .map(|(actor, role)| (actor, role.team()))
                .collect::<alloc::collections::BTreeMap<_, _>>();
            return json!({
                "roles": self.roles, "teams": teams, "night": self.night, "seer_checks": self.seer_checks,
                "antidote": self.antidote, "poison": self.poison, "pending_ballots": self.day.ballots,
            });
        }
        let Some(role) = self.player_role(viewer) else {
            return json!({});
        };
        let mut private = serde_json::Map::new();
        private.insert("role_id".into(), json!(role.id()));
        private.insert("team_id".into(), json!(role.team()));
        if matches!(self.stage, Stage::DayVote | Stage::DayPkVote) {
            if let Some(target) = self.day.ballots.get(&viewer.viewer_id) {
                private.insert("own_ballot".into(), json!(target));
            }
        }
        match role {
            Role::Werewolf => {
                private.insert(
                    "wolf_teammates".into(),
                    json!(
                        self.roles
                            .iter()
                            .filter(
                                |(id, role)| *id != &viewer.viewer_id && **role == Role::Werewolf,
                            )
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
            Role::Villager => {}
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
                entries: self.secret_entries(role, &private_state),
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
                            &format!("{} · {}", role_name(role), role.team()),
                            role,
                        )
                    })
                    .collect(),
                press_to_reveal: false,
            });
        }
        offers.ui.insert(0, self.table_scene());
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
            public_state: self.public_state(),
            private_state,
            allowed_actions: offers.actions,
            ui_directives: offers.ui,
        }
    }

    /// 终局公开角色牌，终局前由相应权限的私密抽屉展示。
    fn table_scene(&self) -> UiDirective {
        let show_roles = self.stage == Stage::Finished;
        let seats = self
            .seats
            .iter()
            .map(|seat| {
                let actor = &seat.actor_id;
                let alive = self.alive.contains(actor);
                let role = show_roles.then(|| self.roles[actor]);
                let mut badges = Vec::new();
                if !alive {
                    badges.push(TableBadge {
                        label: "出局".into(),
                        tone: BadgeTone::Danger,
                    });
                }
                if self.day.pk_candidates.contains(actor) {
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
        layout(item(StageComponent::TableScene {
            actions: Vec::new(),
            seats,
            zones: Vec::new(),
        }))
    }

    fn public_summary(&self) -> String {
        let mut summary = format!("{} 人存活", self.alive.len());
        if matches!(self.stage, Stage::DayPkSpeech | Stage::DayPkVote) {
            let rule = if self.day.pk_candidates.len() == self.alive.len() {
                "全员平票，全体存活玩家复投"
            } else {
                "仅非候选的存活玩家复投"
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
        if self.stage == Stage::Finished {
            if let Some(victory) = self.victory() {
                summary.push_str(&format!(" · {}", victory.summary));
            }
        }
        summary
    }

    fn offer_actions(&self, actor: &str, role: Role, offers: &mut Offers) {
        match self.stage {
            Stage::Night if role == Role::Werewolf => {
                let mut targets: Vec<_> = self.living().collect();
                // 按座次优先列出非队友；允许主动选择狼人，也允许配置中的空刀。
                targets.sort_by_key(|id| self.roles[*id] == Role::Werewolf);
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
                if self.wolf_chat_count(actor) < MAX_WOLF_CHAT {
                    offers.text("private_chat", "狼队密聊", "team");
                }
            }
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
            Stage::DaySpeech | Stage::DayPkSpeech => offers.text("speak", "发表发言", "turn"),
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
    fn secret_entries(&self, role: Role, private: &Value) -> Vec<SecretEntry> {
        let mut entries = alloc::vec![role_entry("身份", role_name(role), role)];
        let name = |id: &str| -> &str {
            self.seats
                .iter()
                .find(|seat| seat.actor_id == id)
                .map_or("", |seat| &seat.display_name)
        };
        if let Some(vote) = private.get("own_ballot") {
            entries.push(entry("本席已投，等待收齐", vote.as_str().map_or("弃票", name)));
        }
        match role {
            Role::Werewolf => {
                for id in private["wolf_teammates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    entries.push(entry("狼队友", name(id)));
                }
                for chat in private["dialogue_history"].as_array().into_iter().flatten() {
                    if let (Some(id), Some(content)) =
                        (chat["actor_id"].as_str(), chat["content"].as_str())
                    {
                        entries.push(entry(name(id), content));
                    }
                }
            }
            Role::Seer => {
                for (id, check) in private["seer_checks"].as_object().into_iter().flatten() {
                    let camp = if check["is_wolf"] == true {
                        "狼人"
                    } else {
                        "好人"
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

    fn text(&mut self, kind: &str, label: &str, channel: &str) {
        self.add(kind, label, json!({
            "type": "object", "x-channel": channel, "additionalProperties": false, "required": ["content"],
            "properties": {"content": {"title": "发言内容", "type": "string", "minLength": 1, "maxLength": MAX_TEXT}},
        }));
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
