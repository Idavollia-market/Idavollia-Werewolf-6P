//! 首夜牵线、实际阵营和情侣连带出局。整局只建立一对情侣。
use alloc::{string::String, vec::Vec};
use plugin_sdk::{
    PluginRng,
    abi::{NewEvent, VisibilityScope},
};
use serde_json::json;

use super::state::{Board, CupidMode, LastWords, Role, Stage, event, personal};

impl Board {
    pub(super) fn teams(&self) -> alloc::collections::BTreeMap<&str, &'static str> {
        self.roles
            .keys()
            .map(|id| (id.as_str(), self.team(id)))
            .collect()
    }

    pub(super) fn partner(&self, actor: &str) -> Option<&str> {
        let [a, b] = self.lovers.as_ref()?;
        if actor == a {
            Some(b)
        } else if actor == b {
            Some(a)
        } else {
            None
        }
    }

    pub(super) fn mixed_pair(&self) -> bool {
        self.lovers
            .as_ref()
            .is_some_and(|[a, b]| self.roles[a].is_wolf() != self.roles[b].is_wolf())
    }

    pub(super) fn pair_alive(&self) -> bool {
        self.lovers
            .as_ref()
            .is_some_and(|pair| pair.iter().all(|id| self.alive.contains(id)))
    }

    /// 死亡不改变阵营。丘比特自连时只占一个胜者名额。
    pub(super) fn team(&self, id: &str) -> &'static str {
        let role = self.roles[id];
        if (role == Role::Cupid || self.partner(id).is_some()) && self.mixed_pair() {
            "lovers"
        } else {
            role.team()
        }
    }

    /// 两位情侣互认，混恋时第三方也认得丘比特。不得附带底牌。
    pub(super) fn bond_info(&self, id: &str) -> Option<serde_json::Value> {
        let pair = self.lovers.as_ref()?;
        if self.roles[id] != Role::Cupid && self.partner(id).is_none() {
            return None;
        }
        let mut info = json!({"lovers": pair, "team_id": self.team(id)});
        if self.mixed_pair() {
            info["cupid_id"] = json!(
                self.roles
                    .iter()
                    .find(|(_, role)| **role == Role::Cupid)
                    .map(|(id, _)| id)
            );
        }
        Some(info)
    }

    /// 首选和次选都可由宿主随机流补齐。人狼恋仅接受一个手选席位，避免借校验探身份。
    pub(super) fn matchmake(
        &mut self,
        choices: &[&str],
        rng: &mut impl PluginRng,
        events: &mut Vec<NewEvent>,
    ) {
        let first = choices
            .first()
            .copied()
            .unwrap_or_else(|| &self.seats[rng.gen_range_usize(0..self.seats.len())].actor_id);
        let second = choices.get(1).copied().unwrap_or_else(|| {
            let options: Vec<_> = self
                .living()
                .filter(|id| {
                    *id != first
                        && (self.config.cupid_mode == CupidMode::Free
                            || self.roles[*id].is_wolf() != self.roles[first].is_wolf())
                })
                .collect();
            options[rng.gen_range_usize(0..options.len())]
        });
        let mut pair: [String; 2] = [first.into(), second.into()];
        pair.sort_by_key(|id| self.seat_no(id));
        self.lovers = Some(pair);
        self.stage = Stage::Night;
        for id in self.living() {
            if let Some(info) = self.bond_info(id) {
                events.push(event("bond_formed", None, info, personal(id)));
            }
        }
    }

    /// 白天先结算直接出局，再移除伴侣，最后决定是否给直接出局者开枪。
    pub(super) fn heartbreak(&mut self, actor: &str, events: &mut Vec<NewEvent>) {
        let Some(partner) = self.partner(actor).map(String::from) else {
            return;
        };
        if !self.alive.remove(&partner) {
            return;
        }
        self.log().heartbreak = Some((self.seat_no(actor), self.seat_no(&partner)));
        events.push(event(
            "heartbreak",
            None,
            json!({"target_id":partner}),
            VisibilityScope::Public,
        ));
        if self.config.last_words == LastWords::All {
            self.day.farewells.push_back(partner);
        }
    }
}
