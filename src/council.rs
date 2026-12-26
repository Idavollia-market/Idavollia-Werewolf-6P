//! 首日竞选、警徽流转、狼人自爆与出局后的发言调度。

use alloc::{string::String, vec::Vec};
use plugin_sdk::abi::{AbiError, NewEvent, VisibilityScope};
use serde_json::json;

use super::state::{Board, Duel, ElectionLog, ExitNote, LastWords, Role, Speech, Stage, event};

impl Board {
    /// 仅在本席有麦时提供自爆，不能打断密投或出局技能。
    pub(super) fn can_explode(&self, role: Role) -> bool {
        self.config.wolf_explode
            && role.in_pack()
            && matches!(
                self.stage,
                Stage::SheriffSpeech
                    | Stage::DaySpeech
                    | Stage::Debate
                    | Stage::SheriffSummary
                    | Stage::DayPkSpeech
            )
    }

    /// 自爆直接结束本日。狼王自爆不能开枪，警长自爆自动撕徽。
    pub(super) fn explode(
        &mut self,
        actor: &str,
        target: Option<&str>,
        events: &mut Vec<NewEvent>,
    ) -> Result<(), AbiError> {
        self.alive.remove(actor);
        self.log().exploded = Some(self.seat_no(actor));
        events.push(event(
            "wolf_exploded",
            Some(actor),
            json!({"target_id":actor}),
            VisibilityScope::Public,
        ));
        if self.stage == Stage::SheriffSpeech {
            self.close_election(None, events);
        }
        if self.sheriff.as_deref() == Some(actor) {
            self.move_badge(None, events);
        }
        if let Some(id) = target {
            self.log().taken = Some(self.seat_no(id));
            events.push(event(
                "white_wolf_take",
                Some(actor),
                json!({"target_id":id}),
                VisibilityScope::Public,
            ));
            // 自爆者和目标均为直接出局，若两人恰为情侣也只结算一次。
            self.skill_death(id, events);
        }
        self.heartbreak(actor, events);
        self.clear_floor();
        self.after_deaths(events)
    }

    /// 自爆带走和决斗出局均不触发开枪，只在全遗言模式安排发言。
    fn skill_death(&mut self, id: &str, events: &mut Vec<NewEvent>) {
        self.alive.remove(id);
        if self.config.last_words == LastWords::All {
            self.day.farewells.push_back(id.into());
        }
        self.heartbreak(id, events);
    }

    pub(super) fn duel(
        &mut self,
        actor: &str,
        target: &str,
        events: &mut Vec<NewEvent>,
    ) -> Result<(), AbiError> {
        let hit = self.roles[target].is_wolf();
        let loser = if hit { target } else { actor };
        self.revealed_knight = Some(actor.into());
        self.log().duel = Some(Duel {
            knight: self.seat_no(actor),
            target: self.seat_no(target),
            hit,
            notes: Vec::new(),
        });
        events.push(event(
            "knight_duel",
            Some(actor),
            json!({"target_id":target,"hit":hit,"loser_id":loser}),
            VisibilityScope::Public,
        ));
        self.skill_death(loser, events);
        if !hit {
            // 保留警长已指定的方向，跳过骑士及因殉情出局的后续发言者。
            self.day.speaker_order.drain(..=self.day.speaker_index);
            self.day.speaker_order.retain(|id| self.alive.contains(id));
            self.day.speaker_index = 0;
        } else {
            self.clear_floor();
        }
        self.after_deaths(events)
    }

    /// 统一处理黎明、放逐及其连锁开枪。胜负已定时不再要求移交或遗言。
    pub(super) fn after_deaths(&mut self, events: &mut Vec<NewEvent>) -> Result<(), AbiError> {
        if self.finish_if_won(events) {
            return Ok(());
        }
        if self
            .sheriff
            .as_ref()
            .is_some_and(|id| !self.alive.contains(id))
        {
            self.stage = Stage::BadgeTransfer;
        } else if !self.day.farewells.is_empty() {
            self.stage = Stage::LastWords;
        } else if self.day.exiled.is_some() || self.log().exploded.is_some() {
            return self.next_night(events);
        } else if let Some(duel) = &self.log().duel {
            if duel.hit {
                return self.next_night(events);
            }
            self.resume_discussion();
        } else if self.round == 1 && self.config.sheriff {
            self.stage = Stage::SheriffSignup;
        } else {
            self.start_speeches();
        }
        Ok(())
    }

    fn exit_note(&mut self, note: ExitNote) {
        let log = self.log();
        if log.exiled.is_some() || log.revealed.is_some() || log.exploded.is_some() {
            log.evening.push(note);
        } else if let Some(duel) = &mut log.duel {
            duel.notes.push(note);
        } else {
            log.morning.push(note);
        }
    }

    /// 只允许向仍能持徽的存活席位移交，空目标为撕徽。
    pub(super) fn move_badge(&mut self, to: Option<&str>, events: &mut Vec<NewEvent>) {
        let old = self.sheriff.take().expect("仅持徽者能移交警徽");
        self.exit_note(ExitNote::Badge {
            seat: self.seat_no(&old),
            to: to.map(|id| self.seat_no(id)),
        });
        self.sheriff = to.map(Into::into);
        events.push(event(
            "badge_changed",
            Some(&old),
            json!({"target_id":to}),
            VisibilityScope::Public,
        ));
    }

    /// 跳过不生成聊天正文，发言只投递一条公开事件。
    pub(super) fn farewell(&mut self, actor: &str, text: Option<&str>, events: &mut Vec<NewEvent>) {
        self.day.farewells.pop_front();
        self.exit_note(ExitNote::Words {
            seat: self.seat_no(actor),
            text: text.map(Into::into),
        });
        if let Some(content) = text {
            self.day.record_speech(Speech {
                actor_id: actor.into(),
                content: content.into(),
            });
            events.push(event(
                "last_words",
                Some(actor),
                json!({"content":content}),
                VisibilityScope::Public,
            ));
        } else {
            events.push(event(
                "last_words_skipped",
                Some(actor),
                json!({}),
                VisibilityScope::Public,
            ));
        }
    }

    /// 两轮声明分别收齐后再一次性公开，不发布进度和到达顺序。
    pub(super) fn declare(&mut self, actor: &str, stay: bool, events: &mut Vec<NewEvent>) {
        self.day.declarations.insert(actor.into(), stay);
        if self.living().any(|id| self.must_act(id)) {
            return;
        }
        let decisions = core::mem::take(&mut self.day.declarations);
        let signup = self.stage == Stage::SheriffSignup;
        if signup {
            self.day.candidates = self
                .living()
                .filter(|id| decisions[*id])
                .map(Into::into)
                .collect();
            let nominees = self
                .day
                .candidates
                .iter()
                .map(|id| self.seat_no(id))
                .collect();
            self.log().election = Some(ElectionLog {
                nominees,
                ..Default::default()
            });
        } else {
            let withdrawn = self
                .day
                .candidates
                .iter()
                .filter(|id| !decisions[*id])
                .map(|id| self.seat_no(id))
                .collect();
            self.election().withdrawn = withdrawn;
            self.day.candidates.retain(|id| decisions[id]);
        }
        events.push(event(
            if signup {
                "sheriff_nominees"
            } else {
                "sheriff_remaining"
            },
            None,
            json!({"candidates":self.day.candidates}),
            VisibilityScope::Public,
        ));
        match self.day.candidates.len() {
            0 => self.close_election(None, events),
            1 => self.close_election(self.day.candidates.first().cloned(), events),
            _ if signup => self.campaign(),
            n if n == self.alive.len() => self.close_election(None, events),
            _ => self.stage = Stage::SheriffVote,
        }
    }

    fn election(&mut self) -> &mut ElectionLog {
        self.log()
            .election
            .as_mut()
            .expect("上警收齐后创建竞选记录")
    }

    fn campaign(&mut self) {
        self.day.speaker_order.clone_from(&self.day.candidates);
        self.day.speaker_index = 0;
        self.stage = Stage::SheriffSpeech;
    }

    /// 警下席位等权投票。首次并列时缩小候选范围，最多加赛一次。
    pub(super) fn sheriff_vote(
        &mut self,
        actor: &str,
        target: Option<&str>,
        events: &mut Vec<NewEvent>,
    ) {
        self.day
            .ballots
            .insert(actor.into(), target.map(Into::into));
        if self.living().any(|id| self.must_act(id)) {
            return;
        }
        let (row, mut leaders) = self.tally(None);
        self.election().votes.push(row);
        events.push(event(
            "sheriff_tally",
            None,
            json!({"runoff":self.day.runoff,"ballots":self.day.ballots}),
            VisibilityScope::Public,
        ));
        self.day.ballots.clear();
        if leaders.len() > 1 && !self.day.runoff {
            self.day.candidates = leaders;
            self.day.runoff = true;
            self.campaign();
        } else {
            let winner = if leaders.len() == 1 {
                leaders.pop()
            } else {
                None
            };
            self.close_election(winner, events);
        }
    }

    fn close_election(&mut self, winner: Option<String>, events: &mut Vec<NewEvent>) {
        self.election().elected = winner.as_deref().map(|id| self.seat_no(id));
        self.election().closed = true;
        self.sheriff = winner;
        self.day.candidates.clear();
        events.push(event(
            "sheriff_result",
            None,
            json!({"target_id":self.sheriff}),
            VisibilityScope::Public,
        ));
        if self.log().exploded.is_none() {
            self.start_speeches();
        }
    }

    /// 按实际在场座次轮转，警长始终最后总结。
    pub(super) fn order_speeches(
        &mut self,
        actor: &str,
        clockwise: bool,
        events: &mut Vec<NewEvent>,
    ) {
        let mut order: Vec<String> = self.living().map(Into::into).collect();
        if !clockwise {
            order.reverse();
        }
        let index = order.iter().position(|id| id == actor).expect("在场警长");
        let len = order.len();
        order.rotate_left((index + 1) % len);
        events.push(event(
            "sheriff_order",
            Some(actor),
            json!({"clockwise":clockwise,"order":order}),
            VisibilityScope::Public,
        ));
        self.day.speaker_order = order;
        self.day.speaker_index = 0;
        self.begin_discussion();
    }
}
