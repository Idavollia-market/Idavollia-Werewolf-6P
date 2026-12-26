//! 每天一场议事。首轮与辩论沿同一座次，质询暂停原队列，举手只在收齐后公开队列。
use super::state::{Board, Speech, Stage, event, personal};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::String,
    vec::Vec,
};
use plugin_sdk::abi::{NewEvent, VisibilityScope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const CHALLENGE_LIMIT: usize = 300;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DiscussionMode {
    #[default]
    Standard,
    Deep,
}

impl DiscussionMode {
    pub fn rounds(self) -> usize {
        match self {
            Self::Standard => 2,
            Self::Deep => 3,
        }
    }
    fn budget(self, n: usize) -> usize {
        (n * (2 * self.rounds() - 1)).div_ceil(2)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Hand {
    Raise,
    Decline,
    Finish,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Question {
    pub origin: Stage,
    pub asker: String,
    pub target: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Discussion {
    // 固定的轮转方向和起点，不因警徽移交、玩家出局或临时答辩改变。
    order: Vec<String>,
    pub round: usize,
    pub remaining: usize,
    last: Option<String>,
    pub question: Option<Question>,
    hands: BTreeMap<String, Hand>,
    finished: BTreeSet<String>,
    asked: BTreeMap<String, usize>,
    replied: BTreeMap<String, usize>,
}

impl Discussion {
    pub fn waiting(&self, id: &str) -> bool {
        !self.finished.contains(id) && !self.hands.contains_key(id)
    }
}

impl Stage {
    pub fn can_question(self) -> bool {
        matches!(
            self,
            Self::DaySpeech | Self::Debate | Self::SheriffSpeech | Self::DayPkSpeech
        )
    }
    pub fn speech_turn(self) -> bool {
        self.can_question() || matches!(self, Self::Reply | Self::SheriffSummary)
    }
    pub fn text_limit(self) -> usize {
        match self {
            Self::Reply => 200,
            Self::Debate | Self::DayPkSpeech => 250,
            _ => 300,
        }
    }
}

impl Board {
    pub(super) fn begin_discussion(&mut self) {
        self.day.discussion = Discussion {
            order: self.day.speaker_order.clone(),
            remaining: self.config.discussion_mode.budget(self.alive.len()),
            ..Default::default()
        };
        self.stage = Stage::DaySpeech;
    }

    pub(super) fn clear_floor(&mut self) {
        self.day.speaker_order.clear();
        self.day.speaker_index = 0;
        self.day.discussion = Discussion::default();
    }

    pub(super) fn discussion_origin(&self) -> Stage {
        self.day
            .discussion
            .question
            .as_ref()
            .map_or(self.stage, |q| q.origin)
    }

    fn individual_limit(&self) -> usize {
        if matches!(
            self.discussion_origin(),
            Stage::SheriffSpeech | Stage::DayPkSpeech
        ) {
            1
        } else {
            self.config.discussion_mode.rounds()
        }
    }

    pub(super) fn can_question(&self, actor: &str, id: &str) -> bool {
        let d = &self.day.discussion;
        let limit = self.individual_limit();
        if id == actor
            || !self.alive.contains(id)
            || d.asked.get(actor).copied().unwrap_or(0) >= limit
            || d.replied.get(id).copied().unwrap_or(0) >= limit
        {
            return false;
        }
        match self.stage {
            Stage::SheriffSpeech => self.day.candidates.iter().any(|c| c == id),
            Stage::DayPkSpeech => self.day.pk_candidates.iter().any(|c| c == id),
            Stage::DaySpeech => d.remaining >= 1,
            Stage::Debate => d.remaining >= 2,
            _ => false,
        }
    }

    pub(super) fn can_recommend(&self, id: &str) -> bool {
        self.alive.contains(id) && self.revealed_idiot.as_deref() != Some(id)
    }

    fn conclude(&mut self) {
        self.clear_floor();
        self.stage = if self.sheriff.is_some() {
            Stage::SheriffSummary
        } else {
            Stage::DayVote
        };
    }

    /// 仅在原队列耗尽或失去可发言者后开始下一轮。过麦不消耗发言额度。
    pub(super) fn resume_discussion(&mut self) {
        let d = &mut self.day.discussion;
        let next = &mut self.day.speaker_order[self.day.speaker_index..];
        if d.round == 0 && !next.is_empty() {
            self.stage = Stage::DaySpeech;
            return;
        }
        if d.remaining > 0 && !next.is_empty() {
            if next.first() != d.last.as_ref() {
                self.stage = Stage::Debate;
                return;
            }
            // 辩论中刚回应的玩家让后面的人先说。首轮的原有发言机会不受影响。
            if next.len() > 1 {
                next.rotate_left(1);
                self.stage = Stage::Debate;
                return;
            }
        }
        if d.remaining > 0
            && d.round < self.config.discussion_mode.rounds()
            && self
                .alive
                .iter()
                .any(|id| d.waiting(id) && Some(id) != d.last.as_ref())
        {
            d.round += 1;
            self.day.speaker_order.clear();
            self.day.speaker_index = 0;
            self.stage = Stage::Raising;
        } else {
            self.conclude();
        }
    }

    pub(super) fn collect_hand(&mut self, actor: &str, hand: Hand, events: &mut Vec<NewEvent>) {
        let d = &mut self.day.discussion;
        d.hands.insert(actor.into(), hand);
        events.push(event(
            "hand_receipt",
            Some(actor),
            json!({"choice":hand}),
            personal(actor),
        ));
        if self.alive.iter().any(|id| d.waiting(id)) {
            return;
        }
        let start = d
            .order
            .iter()
            .position(|id| Some(id) == d.last.as_ref())
            .map_or(0, |i| i + 1);
        for id in d.order.iter().cycle().skip(start).take(d.order.len()) {
            match d.hands.remove(id) {
                Some(Hand::Raise) => self.day.speaker_order.push(id.clone()),
                Some(Hand::Finish) => {
                    d.finished.insert(id.clone());
                }
                _ => {}
            }
        }
        if self.day.speaker_order.is_empty()
            || (self.day.speaker_order.len() == 1
                && self.day.speaker_order.first() == d.last.as_ref())
        {
            self.conclude();
        } else {
            self.stage = Stage::Debate;
            events.push(event(
                "debate_opened",
                None,
                json!({"round":d.round,"queue":self.day.speaker_order}),
                VisibilityScope::Public,
            ));
        }
    }

    pub(super) fn discuss(
        &mut self,
        actor: &str,
        text: Option<&str>,
        target: Option<&str>,
        events: &mut Vec<NewEvent>,
    ) {
        let stage = self.stage;
        let origin = self.discussion_origin();
        let mut payload = json!({"phase":stage.id()});
        if let Some(id) = target {
            payload["target_id"] = json!(id);
        }
        if let Some(q) = &self.day.discussion.question {
            payload["reply_to"] = json!(q.asker);
        }
        if let Some(content) = text {
            let line = match (stage, target) {
                (Stage::SheriffSummary, Some(id)) => {
                    self.log().recommendation = Some((self.seat_no(actor), self.seat_no(id)));
                    format!("【警长归票 · {}号】{content}", self.seat_no(id))
                }
                (Stage::SheriffSummary, None) => format!("【警长总结】{content}"),
                (_, Some(id)) => format!("【质询{}号】{content}", self.seat_no(id)),
                (Stage::Reply, _) => format!(
                    "【回应{}号】{content}",
                    self.seat_no(&self.day.discussion.question.as_ref().unwrap().asker)
                ),
                _ => content.into(),
            };
            payload["content"] = json!(line);
            self.day.record_speech(Speech {
                actor_id: actor.into(),
                content: line,
            });
            let d = &mut self.day.discussion;
            d.last = Some(actor.into());
            if stage == Stage::Debate
                || (stage == Stage::Reply && matches!(origin, Stage::DaySpeech | Stage::Debate))
            {
                d.remaining -= 1;
            }
            if stage == Stage::Reply {
                *d.replied.entry(actor.into()).or_default() += 1;
            }
        }
        events.push(event(
            if text.is_some() {
                "player_spoke"
            } else {
                "speech_passed"
            },
            Some(actor),
            payload,
            VisibilityScope::Public,
        ));
        if stage == Stage::SheriffSummary {
            self.stage = Stage::DayVote;
            return;
        }
        let d = &mut self.day.discussion;
        if stage == Stage::Reply {
            d.question = None;
        } else {
            self.day.speaker_index += 1;
            if let Some(id) = target {
                *d.asked.entry(actor.into()).or_default() += 1;
                d.question = Some(Question {
                    origin,
                    asker: actor.into(),
                    target: id.into(),
                });
                self.stage = Stage::Reply;
                return;
            }
        }
        if matches!(origin, Stage::DaySpeech | Stage::Debate) {
            self.resume_discussion();
        } else if self.day.speaker_index < self.day.speaker_order.len() {
            self.stage = origin;
        } else {
            self.stage = match origin {
                Stage::SheriffSpeech if self.day.runoff => Stage::SheriffVote,
                Stage::SheriffSpeech => Stage::SheriffWithdraw,
                _ => Stage::DayPkVote,
            };
        }
    }

    pub(super) fn public_discussion(&self) -> Option<Value> {
        if !self.stage.speech_turn() && self.stage != Stage::Raising {
            return None;
        }
        let d = &self.day.discussion;
        let mut data = json!({"origin":self.discussion_origin().id(),"round":d.round,
            "speaker":self.active_speaker(),"queue":self.pending_speakers()});
        if let Some(q) = &d.question {
            data["asker"] = json!(q.asker);
        }
        if !d.order.is_empty() {
            data["remaining"] = json!(d.remaining);
            data["total"] = json!(self.config.discussion_mode.budget(d.order.len()));
            data["rounds"] = json!(self.config.discussion_mode.rounds());
        }
        Some(data)
    }

    pub(super) fn pending_speakers(&self) -> &[String] {
        let first = self.day.speaker_index + usize::from(self.stage.can_question());
        self.day.speaker_order.get(first..).unwrap_or_default()
    }

    pub(super) fn own_discussion(&self, id: &str) -> Option<Value> {
        if !self.alive.contains(id) {
            return None;
        }
        let d = &self.day.discussion;
        let limit = self.individual_limit();
        let mut own = json!({"limit":limit,"questions":limit-d.asked.get(id).copied().unwrap_or(0),
            "replies":limit-d.replied.get(id).copied().unwrap_or(0)});
        match self.discussion_origin() {
            Stage::SheriffSpeech if self.day.candidates.iter().any(|c| c == id) => {}
            Stage::DayPkSpeech if self.day.pk_candidates.iter().any(|c| c == id) => {}
            Stage::DaySpeech | Stage::Raising | Stage::Debate => {
                let finished = d.finished.contains(id);
                let available = limit - d.round
                    + usize::from(self.stage == Stage::Raising && !d.hands.contains_key(id));
                own["hands_left"] = json!(if finished
                    || matches!(d.hands.get(id), Some(Hand::Finish))
                {
                    0
                } else {
                    available
                });
                own["finished"] = json!(finished);
                if let Some(hand) = d.hands.get(id) {
                    own["choice"] = json!(hand);
                }
            }
            _ => return None,
        }
        Some(own)
    }
}
