//! 狼人杀增量桌面演出脚本
//!
//! 职责：
//!   1. 仅从引擎按当前查看者权限裁剪后的 `step_events` 派生昼夜转场、发言焦点、投票统计、查验窥视与出局反馈。
//!   2. 严格确保夜间私密事件（预言家查验、女巫刀口、狼队意向）不泄露至非授权视角。

use alloc::{collections::BTreeMap, format, string::String, vec::Vec};
use plugin_sdk::abi::*;

use super::state::{Board, Stage};

fn cue(kind: MotionKind, group: u16) -> MotionCue {
    MotionCue {
        group,
        kind,
        subject: None,
        from: None,
        to: None,
        via: Vec::new(),
        face: None,
        count_from: None,
        count_to: None,
        index: None,
        angle: None,
        result: None,
        card_asset: None,
        title: None,
        detail: None,
        hold_ms: None,
    }
}

impl Board {
    /// 基于已裁剪的本步可见事件构造狼人杀增量演出脚本。
    pub(super) fn presentation(
        &self,
        viewer: &ViewerContext,
        step_events: &[GameEvent],
    ) -> Option<Presentation> {
        if step_events.is_empty() {
            return None;
        }
        let mut cues = Vec::new();
        let mut group: u16 = 0;
        let last_seq = step_events.last().map_or(0, |event| event.seq);

        for event in step_events {
            match event.event_type.as_str() {
                "night_started" => {
                    let round_num = event.payload["round_num"]
                        .as_u64()
                        .unwrap_or(self.round as u64);
                    let mut phase = cue(MotionKind::Phase, group);
                    phase.title = Some(format!("第 {round_num} 夜 · 夜幕降临"));
                    phase.detail = Some("天黑请闭眼".into());
                    cues.push(phase);
                    group = group.saturating_add(1);
                }
                "wolf_intent" if viewer.access != ViewerAccess::Spectator => {
                    if let Some(target) = event.payload["target_id"].as_str() {
                        let mut mark = cue(MotionKind::Highlight, group);
                        mark.to = Some(BoardAnchor::Seat {
                            actor_id: target.into(),
                        });
                        mark.title = Some("狼队意向".into());
                        cues.push(mark);
                        group = group.saturating_add(1);
                    }
                }
                "seer_result" if viewer.access != ViewerAccess::Spectator => {
                    if let Some(target) = event.payload["target_id"].as_str() {
                        let is_wolf = event.payload["is_wolf"].as_bool().unwrap_or(false);
                        let mut peek = cue(MotionKind::Peek, group);
                        peek.to = Some(BoardAnchor::Seat {
                            actor_id: target.into(),
                        });
                        peek.face = Some(CardFace::Up);
                        peek.result = Some(if is_wolf {
                            "查验：狼人".into()
                        } else {
                            "查验：非狼".into()
                        });
                        peek.hold_ms = Some(760);
                        cues.push(peek);
                        group = group.saturating_add(1);
                    }
                }
                "witch_knife" if viewer.access != ViewerAccess::Spectator => {
                    if let Some(target) = event.payload["target_id"].as_str() {
                        let mut deliver = cue(MotionKind::Deliver, group);
                        deliver.from = Some(BoardAnchor::Seat {
                            actor_id: target.into(),
                        });
                        deliver.to = Some(BoardAnchor::Slot {
                            id: "secret_drawer".into(),
                        });
                        deliver.title = Some("今晚刀口".into());
                        cues.push(deliver);
                        group = group.saturating_add(1);
                    }
                }
                "dawn" => {
                    let round_num = event.payload["round_num"]
                        .as_u64()
                        .unwrap_or(self.round as u64);
                    let peaceful = event.payload["peaceful"].as_bool().unwrap_or(false);
                    let mut phase = cue(MotionKind::Phase, group);
                    phase.title = Some(format!("第 {round_num} 天 · 天亮了"));
                    phase.detail = Some(if peaceful {
                        "昨晚是平安夜".into()
                    } else {
                        "昨夜有人倒牌".into()
                    });
                    cues.push(phase);
                    group = group.saturating_add(1);

                    if peaceful {
                        let mut toast = cue(MotionKind::Float, group);
                        toast.result = Some("平安夜".into());
                        cues.push(toast);
                        group = group.saturating_add(1);
                    } else if let Some(deaths) = event.payload["deaths"].as_array() {
                        for id in deaths.iter().filter_map(|v| v.as_str()) {
                            let mut elim = cue(MotionKind::Eliminate, group);
                            elim.to = Some(BoardAnchor::Seat {
                                actor_id: id.into(),
                            });
                            elim.result = Some("昨夜出局".into());
                            cues.push(elim);
                        }
                        group = group.saturating_add(1);
                    }
                }
                "player_spoke" | "speech_passed" | "last_words" => {
                    if let Some(actor) = event.actor_id.as_deref() {
                        let mut speaker = cue(MotionKind::Speaker, group);
                        speaker.from = Some(BoardAnchor::Seat {
                            actor_id: actor.into(),
                        });
                        speaker.to = Some(BoardAnchor::Seat {
                            actor_id: self
                                .active_speaker()
                                .cloned()
                                .unwrap_or_else(|| actor.into()),
                        });
                        cues.push(speaker);
                        group = group.saturating_add(1);
                    }
                }
                "sheriff_result" | "badge_changed" => {
                    let mut badge = cue(MotionKind::Float, group);
                    if let Some(id) = event.payload["target_id"].as_str() {
                        badge.to = Some(BoardAnchor::Seat {
                            actor_id: id.into(),
                        });
                        badge.result = Some("获得警徽".into());
                    } else {
                        badge.result = Some("本局无警长".into());
                    }
                    cues.push(badge);
                    group = group.saturating_add(1);
                }
                "vote_tally" | "sheriff_tally" => {
                    if let Some(ballots) = event.payload["ballots"].as_object() {
                        let mut counts = BTreeMap::<&str, i64>::new();
                        for target in ballots.values().filter_map(|v| v.as_str()) {
                            *counts.entry(target).or_default() += 1;
                        }
                        let extra = event.payload["sheriff_id"]
                            .as_str()
                            .and_then(|id| ballots.get(id))
                            .and_then(|v| v.as_str());
                        for (target, votes) in counts {
                            let weighted = extra == Some(target);
                            let mut count = cue(
                                if weighted {
                                    MotionKind::Float
                                } else {
                                    MotionKind::Count
                                },
                                group,
                            );
                            count.to = Some(BoardAnchor::Seat {
                                actor_id: target.into(),
                            });
                            if weighted {
                                count.result = Some(format!("{votes}.5 票"));
                            } else {
                                count.title = Some("得票".into());
                                count.count_from = Some(0);
                                count.count_to = Some(votes);
                            }
                            cues.push(count);
                        }
                        group = group.saturating_add(1);
                    }
                    if self.stage == Stage::DayPkSpeech && !self.day.pk_candidates.is_empty() {
                        for candidate in &self.day.pk_candidates {
                            let mut focus = cue(MotionKind::Focus, group);
                            focus.to = Some(BoardAnchor::Seat {
                                actor_id: candidate.clone(),
                            });
                            focus.title = Some("平票 PK".into());
                            cues.push(focus);
                        }
                        group = group.saturating_add(1);
                    }
                }
                "shot" | "idiot_revealed" | "player_exiled" | "wolf_exploded" | "heartbreak"
                | "white_wolf_take" | "knight_duel" => {
                    let key = if event.event_type == "knight_duel" {
                        "loser_id"
                    } else {
                        "target_id"
                    };
                    if let Some(target) = event.payload[key].as_str() {
                        let mut elim = cue(
                            if event.event_type == "idiot_revealed" {
                                MotionKind::Highlight
                            } else {
                                MotionKind::Eliminate
                            },
                            group,
                        );
                        elim.to = Some(BoardAnchor::Seat {
                            actor_id: target.into(),
                        });
                        elim.result = Some(
                            match event.event_type.as_str() {
                                "shot" => "中枪出局",
                                "heartbreak" => "殉情出局",
                                "white_wolf_take" => "白狼王带走",
                                "knight_duel" if event.payload["hit"] == true => "骑士命中狼牌",
                                "knight_duel" => "决斗失败，骑士出局",
                                "wolf_exploded" => "狼人自爆",
                                "idiot_revealed" => "白痴翻牌 · 留场失票",
                                _ => "被放逐",
                            }
                            .into(),
                        );
                        cues.push(elim);
                        group = group.saturating_add(1);
                    }
                }
                "peaceful_day" => {
                    let mut toast = cue(MotionKind::Float, group);
                    toast.result = Some("平安日 · 无人放逐".into());
                    cues.push(toast);
                    group = group.saturating_add(1);
                }
                "roles_revealed" => {
                    if let Some(roles) = event.payload["roles"].as_object() {
                        for (actor, role) in roles {
                            let Some(role_id) = role.as_str() else {
                                continue;
                            };
                            let mut flip = cue(MotionKind::Flip, group);
                            flip.subject = Some(MotionSubject::Asset {
                                asset_id: format!("role-{role_id}"),
                                label: Some(String::from(role_id)),
                            });
                            flip.to = Some(BoardAnchor::Seat {
                                actor_id: actor.clone(),
                            });
                            flip.face = Some(CardFace::Up);
                            cues.push(flip);
                        }
                        group = group.saturating_add(1);
                    }
                }
                _ => {}
            }
        }

        (!cues.is_empty()).then_some(Presentation {
            batch_id: format!("{last_seq}"),
            mode: PresentationMode::Immediate,
            cues,
        })
    }
}
