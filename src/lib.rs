//! 狼人杀规则入口
//!
//! 职责：
//!   1. 接入 WASM ABI，初始化身份并执行无状态规则裁决。
//!   2. 向宿主提供按权限裁剪的视图与超时动作。

#![cfg_attr(not(test), no_std)]

extern crate alloc;
// 使用目标工具链的分配器和 panic 运行时，规则只使用 core 与 alloc。
#[cfg(not(test))]
extern crate std;

mod actions;
mod council;
mod cupid;
mod discussion;
mod presentation;
mod state;
mod view;

use alloc::vec::Vec;
use plugin_sdk::{AtpPlugin, PluginRng, abi::*, export_plugin};
use serde_json::json;

use state::{Board, Config, event, personal};

const MIN_PLAYERS: usize = 6;
const MAX_PLAYERS: usize = 16;

/// 按权威状态裁决 6 至 16 人对局。
#[derive(Default)]
pub struct WerewolfGame;

impl AtpPlugin for WerewolfGame {
    fn init_game(
        &self,
        mut input: InitGameInput,
        rng: &mut impl PluginRng,
    ) -> Result<InitGameOutput, AbiError> {
        let config = Config::read(input.config)?;
        if input.players.iter().any(|p| p.seat_no == 0) {
            return Err(AbiError::new("invalid_players", "座号必须从 1 开始"));
        }
        input.players.retain(|p| p.player_type != PlayerType::Gm);
        input.players.sort_unstable_by_key(|p| p.seat_no);
        let count = input.players.len();
        let ids: alloc::collections::BTreeSet<_> = input.players.iter().map(|p| &p.id).collect();
        if !(MIN_PLAYERS..=MAX_PLAYERS).contains(&count)
            || ids.len() != count
            || ids.iter().any(|id| id.trim().is_empty())
            || input
                .players
                .windows(2)
                .any(|p| p[0].seat_no == p[1].seat_no)
        {
            return Err(AbiError::new(
                "invalid_players",
                "需要 6 至 16 个标识与座次各不相同的参战席位",
            ));
        }

        let mut roles = config.deck(count)?;
        rng.shuffle(&mut roles);
        let seats: Vec<_> = input
            .players
            .into_iter()
            .map(|p| PlayerSeatView {
                actor_id: p.id,
                seat_no: p.seat_no,
                display_name: p.display_name,
            })
            .collect();
        let roles = seats
            .iter()
            .zip(roles)
            .map(|(seat, role)| (seat.actor_id.clone(), role))
            .collect();
        let board = Board::new(input.room_id, config, seats, roles);
        let mut events = Vec::with_capacity(count + 1);
        events.push(event(
            "night_started",
            None,
            json!({"round_num": 1}),
            VisibilityScope::Public,
        ));
        for seat in &board.seats {
            let id = seat.actor_id.as_str();
            let role = board.roles[id];
            events.push(event(
                "role_dealt",
                Some(id),
                json!({"role_id": role.id(), "team_id": role.team()}),
                personal(id),
            ));
        }
        let identities = board
            .roles
            .iter()
            .map(|(id, role)| {
                (
                    id.clone(),
                    PlayerIdentity {
                        role_id: Some(role.id().into()),
                        team_id: Some(role.team().into()),
                    },
                )
            })
            .collect();
        Ok(InitGameOutput {
            state: PluginState {
                phase: board.phase(),
                data: board.encode()?,
                identities,
            },
            events,
        })
    }

    fn project_view(&self, input: ProjectViewInput) -> Result<ProjectedView, AbiError> {
        Ok(Board::decode(input.state.data)?.project(input.viewer))
    }

    fn project_presentation(
        &self,
        input: ProjectPresentationInput,
    ) -> Result<Option<Presentation>, AbiError> {
        Ok(Board::decode(input.state.data)?.presentation(&input.viewer, &input.step_events))
    }

    fn validate_action(&self, input: ValidateActionInput) -> Result<ValidationResult, AbiError> {
        let board = Board::decode(input.state)?;
        Ok(match board.parse_action(&input.actor_id, &input.action) {
            Ok(_) => ValidationResult::Valid,
            Err(rejection) => rejection.validation(),
        })
    }

    fn apply_action(
        &self,
        input: ApplyActionInput,
        rng: &mut impl PluginRng,
    ) -> Result<ApplyActionOutput, AbiError> {
        let mut state = input.state;
        let mut board = Board::decode(state.data)?;
        let matchmaking = board.stage == state::Stage::Matchmaking;
        let action = board
            .parse_action(&input.actor_id, &input.action)
            .map_err(|e| e.abi())?;
        let mut events = Vec::new();
        board.apply(&input.actor_id, action, rng, &mut events)?;
        if matchmaking {
            for (id, identity) in &mut state.identities {
                identity.team_id = Some(board.team(id).into());
            }
        }
        let phase = board.phase();
        // 逐席发言共享阶段名，每次过麦仍需让房间重新计时并拒绝过期动作。
        let reenter_phase = phase.name == state.phase.name
            && phase.floor_mode == FloorMode::Sequential
            && phase.active_speaker_id != state.phase.active_speaker_id;
        state.phase = phase;
        state.data = board.encode()?;
        Ok(ApplyActionOutput {
            state,
            events,
            reenter_phase,
        })
    }

    fn check_victory(&self, input: CheckVictoryInput) -> Result<Option<VictoryResult>, AbiError> {
        Ok(Board::decode(input.state)?.victory())
    }

    fn get_fallback_action(
        &self,
        input: FallbackActionInput,
    ) -> Result<Option<GameAction>, AbiError> {
        Ok(Board::decode(input.state.data)?.fallback(&input.actor_id))
    }
}

export_plugin!(WerewolfGame);

/// 验证规则边界、兜底动作以及跨权限隔离。
#[cfg(test)]
mod tests;
