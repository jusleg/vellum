use std::cmp::Reverse;

use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc, Weekday};
use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::types::{AlertPin, PlaylistItem};
use crate::{ALERT_MAX_REFRESH_SECS, BATTERY_RECOVERY_HYSTERESIS_VOLTS};

/// Half-open `[start_hour, end_hour)` hour window supporting midnight wrap-around.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TimeWindow {
    pub start_hour: Option<u8>,
    pub end_hour: Option<u8>,
}

impl TimeWindow {
    pub fn validate(self) -> Result<(), CoreError> {
        match (self.start_hour, self.end_hour) {
            (None, None) => Ok(()),
            (Some(s), Some(e)) => {
                if s >= 24 || e >= 24 {
                    return Err(CoreError::InvalidTimeWindow {
                        start: self.start_hour,
                        end: self.end_hour,
                        reason: "hours must be in 0..=23",
                    });
                }
                Ok(())
            }
            _ => Err(CoreError::InvalidTimeWindow {
                start: self.start_hour,
                end: self.end_hour,
                reason: "start_hour and end_hour must either both be set or both be null",
            }),
        }
    }

    /// Evaluates a playlist item window (`None/None` = always eligible; single-null = inactive).
    pub fn is_playlist_active(self, hour: u8) -> bool {
        match (self.start_hour, self.end_hour) {
            (None, None) => true,
            (Some(s), Some(e)) => hour_in_window(hour, s, e),
            _ => false,
        }
    }

    /// Evaluates a quiet-hours window (`None/None` = disabled; single-null = disabled).
    pub fn is_quiet_active(self, hour: u8) -> bool {
        match (self.start_hour, self.end_hour) {
            (Some(s), Some(e)) => hour_in_window(hour, s, e),
            _ => false,
        }
    }
}

fn hour_in_window(hour: u8, start: u8, end: u8) -> bool {
    if hour >= 24 || start >= 24 || end >= 24 || start == end {
        return false;
    }
    if start < end {
        hour >= start && hour < end
    } else {
        // Midnight wrap, e.g., [22, 6): active for 22, 23, 0, 1, 2, 3, 4, 5.
        hour >= start || hour < end
    }
}

/// Checks whether a 7-bit `days_mask` (`Mon = 1 << 0 .. Sun = 1 << 6`) includes `weekday`.
pub fn days_mask_includes(mask: u8, weekday: Weekday) -> bool {
    let bit = match weekday {
        Weekday::Mon => 1u8 << 0,
        Weekday::Tue => 1u8 << 1,
        Weekday::Wed => 1u8 << 2,
        Weekday::Thu => 1u8 << 3,
        Weekday::Fri => 1u8 << 4,
        Weekday::Sat => 1u8 << 5,
        Weekday::Sun => 1u8 << 6,
    };
    (mask & bit) != 0
}

/// Pure battery hysteresis decision (`INV-SCHED-07`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BatteryPinAction {
    None,
    UpsertCriticalPin,
    ClearCriticalPin,
}

pub fn evaluate_battery_hysteresis(
    voltage: Option<f64>,
    critical_volts: f64,
    has_active_battery_pin: bool,
) -> BatteryPinAction {
    let Some(v) = voltage.filter(|v| v.is_finite()) else {
        return BatteryPinAction::None;
    };
    if v < critical_volts {
        BatteryPinAction::UpsertCriticalPin
    } else if v >= critical_volts + BATTERY_RECOVERY_HYSTERESIS_VOLTS && has_active_battery_pin {
        BatteryPinAction::ClearCriticalPin
    } else {
        // Intermediate hysteresis band: preserve existing pin, do not create new pin.
        BatteryPinAction::None
    }
}

/// Canonical scheduler state enum aligned 1:1 with `docs/state/scheduler.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SchedulerState {
    AlertOverride,
    EligibleWindow,
    FallbackAllEnabled,
    FallbackEmpty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleSelection {
    AlertPin(AlertPin),
    Screen {
        screen_id: String,
        playlist_item_id: String,
    },
    EmptyFallback,
}

#[derive(Debug, Clone)]
pub struct ScheduleInput<T: TimeZone> {
    pub device_id: String,
    pub now_local: DateTime<T>,
    pub default_refresh_secs: u32,
    pub quiet_window: TimeWindow,
    pub quiet_refresh_secs: u32,
    pub cursor_index: usize,
    pub playlist_items: Vec<PlaylistItem>,
    pub alert_pins: Vec<AlertPin>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleDecision {
    pub state: SchedulerState,
    pub selection: ScheduleSelection,
    pub next_cursor_index: usize,
    pub refresh_rate_secs: u32,
}

/// Pure, I/O-free Smart Scheduler decision function (`SPEC.md §6`, `INV-SCHED-01..06`).
pub fn evaluate_schedule<T: TimeZone>(input: &ScheduleInput<T>) -> ScheduleDecision {
    let now_utc: DateTime<Utc> = input.now_local.to_utc();

    // Step 1: Active unexpired alert override (`INV-SCHED-01`, `INV-SCHED-02`, `INV-SCHED-03`).
    let mut active_alerts: Vec<&AlertPin> = input
        .alert_pins
        .iter()
        .filter(|pin| {
            pin.cleared_at.is_none()
                && pin.expires_at.is_none_or(|exp| exp > now_utc)
                && pin
                    .device_id
                    .as_deref()
                    .is_none_or(|did| did == input.device_id)
        })
        .collect();

    // Numeric severity rank DESC (Critical=2 > Warn=1), device-specific > global,
    // created_at DESC, id DESC.
    active_alerts.sort_by_key(|pin| {
        (
            Reverse(pin.severity.rank()),
            Reverse(pin.device_id.is_some()),
            Reverse(pin.created_at),
            Reverse(pin.id.as_str()),
        )
    });

    if let Some(winner) = active_alerts.first() {
        return ScheduleDecision {
            state: SchedulerState::AlertOverride,
            selection: ScheduleSelection::AlertPin((*winner).clone()),
            next_cursor_index: input.cursor_index, // INV-SCHED-02: never advance cursor
            refresh_rate_secs: input.default_refresh_secs.min(ALERT_MAX_REFRESH_SECS),
        };
    }

    // Compute adaptive refresh rate using resolved local hour (`INV-SCHED-04`).
    let local_hour = input.now_local.hour() as u8;
    let local_weekday = input.now_local.weekday();
    let refresh_rate_secs = if input.quiet_window.is_quiet_active(local_hour) {
        input.quiet_refresh_secs
    } else {
        input.default_refresh_secs
    };

    // Step 2: Load enabled playlist items in deterministic order `position ASC, id ASC`.
    let mut enabled: Vec<&PlaylistItem> = input
        .playlist_items
        .iter()
        .filter(|item| item.enabled)
        .collect();
    enabled.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.id.cmp(&b.id)));

    if enabled.is_empty() {
        return ScheduleDecision {
            state: SchedulerState::FallbackEmpty,
            selection: ScheduleSelection::EmptyFallback,
            next_cursor_index: input.cursor_index,
            refresh_rate_secs,
        };
    }

    // Step 3: Time-window & day-of-week filtering (`INV-SCHED-04`).
    let windowed: Vec<&PlaylistItem> = enabled
        .iter()
        .copied()
        .filter(|item| {
            let win = TimeWindow {
                start_hour: item.start_hour,
                end_hour: item.end_hour,
            };
            days_mask_includes(item.days_mask, local_weekday) && win.is_playlist_active(local_hour)
        })
        .collect();

    let (state, eligible) = if !windowed.is_empty() {
        (SchedulerState::EligibleWindow, windowed)
    } else {
        (SchedulerState::FallbackAllEnabled, enabled)
    };

    // Step 4: Deterministic round-robin selection & cursor advancement.
    let idx = input.cursor_index % eligible.len();
    let chosen = eligible[idx];
    let next_cursor_index = (idx + 1) % eligible.len();

    ScheduleDecision {
        state,
        selection: ScheduleSelection::Screen {
            screen_id: chosen.screen_id.clone(),
            playlist_item_id: chosen.id.clone(),
        },
        next_cursor_index,
        refresh_rate_secs,
    }
}

#[cfg(test)]
mod scheduler_model_tests {
    use super::*;
    use crate::types::AlertSeverity;
    use crate::{DAYS_MASK_ALL, DEFAULT_CRITICAL_BATTERY_VOLTS};
    use chrono::TimeZone;
    use proptest::prelude::*;
    use stateright::{Checker, Model, Property};

    fn mk_item(
        id: &str,
        screen_id: &str,
        pos: i64,
        start: Option<u8>,
        end: Option<u8>,
    ) -> PlaylistItem {
        PlaylistItem {
            id: id.to_owned(),
            playlist_id: "pl-1".to_owned(),
            screen_id: screen_id.to_owned(),
            position: pos,
            enabled: true,
            start_hour: start,
            end_hour: end,
            days_mask: DAYS_MASK_ALL,
        }
    }

    fn mk_alert(
        id: &str,
        device_id: Option<&str>,
        severity: AlertSeverity,
        created_secs: i64,
        expires_secs: Option<i64>,
    ) -> AlertPin {
        AlertPin {
            id: id.to_owned(),
            device_id: device_id.map(str::to_owned),
            key: format!("key-{id}"),
            title: "Alert".to_owned(),
            message: "Message".to_owned(),
            severity,
            screen_id: None,
            expires_at: expires_secs.map(|s| Utc.timestamp_opt(s, 0).unwrap()),
            created_at: Utc.timestamp_opt(created_secs, 0).unwrap(),
            cleared_at: None,
        }
    }

    #[test]
    fn model_midnight_wrap_and_single_null_window() {
        let wrap = TimeWindow {
            start_hour: Some(22),
            end_hour: Some(6),
        };
        assert!(wrap.validate().is_ok());
        for h in [22, 23, 0, 1, 5] {
            assert!(wrap.is_playlist_active(h), "expected active at {h}");
            assert!(wrap.is_quiet_active(h), "expected quiet at {h}");
        }
        for h in [6, 12, 21] {
            assert!(!wrap.is_playlist_active(h), "expected inactive at {h}");
            assert!(!wrap.is_quiet_active(h), "expected not quiet at {h}");
        }

        let single_null = TimeWindow {
            start_hour: Some(8),
            end_hour: None,
        };
        assert!(single_null.validate().is_err());
        assert!(!single_null.is_playlist_active(10));
        assert!(!single_null.is_quiet_active(10));
    }

    #[test]
    fn model_alert_tie_breaking_uses_numeric_severity_then_device_then_recency() {
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let input = ScheduleInput {
            device_id: "dev-1".to_owned(),
            now_local: now,
            default_refresh_secs: 900,
            quiet_window: TimeWindow {
                start_hour: None,
                end_hour: None,
            },
            quiet_refresh_secs: 3600,
            cursor_index: 3,
            playlist_items: vec![mk_item("i1", "s1", 0, None, None)],
            alert_pins: vec![
                // Newer warn on device must lose to older global critical (INV-SCHED-03).
                mk_alert(
                    "a-warn",
                    Some("dev-1"),
                    AlertSeverity::Warn,
                    1_699_999_999,
                    None,
                ),
                mk_alert(
                    "a-crit-global",
                    None,
                    AlertSeverity::Critical,
                    1_699_990_000,
                    None,
                ),
                mk_alert(
                    "a-crit-dev",
                    Some("dev-1"),
                    AlertSeverity::Critical,
                    1_699_980_000,
                    None,
                ),
            ],
        };

        let decision = evaluate_schedule(&input);
        assert_eq!(decision.state, SchedulerState::AlertOverride);
        assert_eq!(decision.next_cursor_index, 3); // INV-SCHED-02
        assert_eq!(decision.refresh_rate_secs, 300); // INV-SCHED-01
        match decision.selection {
            ScheduleSelection::AlertPin(pin) => assert_eq!(pin.id, "a-crit-dev"),
            other => panic!("expected AlertPin, got {other:?}"),
        }
    }

    #[test]
    fn model_battery_hysteresis_inv_sched_07() {
        // Below 3.30 -> upsert
        assert_eq!(
            evaluate_battery_hysteresis(Some(3.29), DEFAULT_CRITICAL_BATTERY_VOLTS, false),
            BatteryPinAction::UpsertCriticalPin
        );
        // Hysteresis band [3.30, 3.45): preserve existing pin, don't create new
        assert_eq!(
            evaluate_battery_hysteresis(Some(3.38), DEFAULT_CRITICAL_BATTERY_VOLTS, true),
            BatteryPinAction::None
        );
        assert_eq!(
            evaluate_battery_hysteresis(Some(3.38), DEFAULT_CRITICAL_BATTERY_VOLTS, false),
            BatteryPinAction::None
        );
        // Recovery >= 3.45 -> clear active pin
        assert_eq!(
            evaluate_battery_hysteresis(Some(3.45), DEFAULT_CRITICAL_BATTERY_VOLTS, true),
            BatteryPinAction::ClearCriticalPin
        );
        assert_eq!(
            evaluate_battery_hysteresis(Some(3.45), DEFAULT_CRITICAL_BATTERY_VOLTS, false),
            BatteryPinAction::None
        );
    }

    proptest! {
        #[test]
        fn model_proptest_scheduler_invariants(
            hour in 0u8..24,
            q_start in 0u8..24,
            q_end in 0u8..24,
            default_refresh in 60u32..7200,
            quiet_refresh in 300u32..14400,
            cursor in 0usize..20,
            has_alert in any::<bool>(),
            item_count in 0usize..6,
        ) {
            let now = Utc.with_ymd_and_hms(2026, 6, 15, u32::from(hour), 0, 0).unwrap();
            let items: Vec<PlaylistItem> = (0..item_count)
                .map(|i| mk_item(&format!("i{i}"), &format!("s{i}"), i as i64, None, None))
                .collect();
            let alerts = if has_alert {
                vec![mk_alert("a1", None, AlertSeverity::Warn, 1_700_000_000, None)]
            } else {
                vec![]
            };

            let input = ScheduleInput {
                device_id: "dev-1".to_owned(),
                now_local: now,
                default_refresh_secs: default_refresh,
                quiet_window: TimeWindow {
                    start_hour: Some(q_start),
                    end_hour: Some(q_end),
                },
                quiet_refresh_secs: quiet_refresh,
                cursor_index: cursor,
                playlist_items: items,
                alert_pins: alerts,
            };

            let decision = evaluate_schedule(&input);

            if has_alert {
                // INV-SCHED-01 & INV-SCHED-02
                prop_assert_eq!(decision.state, SchedulerState::AlertOverride);
                prop_assert_eq!(decision.next_cursor_index, cursor);
                prop_assert!(decision.refresh_rate_secs <= default_refresh.min(ALERT_MAX_REFRESH_SECS));
            } else if item_count == 0 {
                // INV-SCHED-04 empty fallback
                prop_assert_eq!(decision.state, SchedulerState::FallbackEmpty);
                prop_assert_eq!(decision.next_cursor_index, cursor);
            } else {
                prop_assert_eq!(decision.state, SchedulerState::EligibleWindow);
                prop_assert!(decision.next_cursor_index < item_count);
                let expected_idx = cursor % item_count;
                let expected_next = (expected_idx + 1) % item_count;
                prop_assert_eq!(decision.next_cursor_index, expected_next);
                match decision.selection {
                    ScheduleSelection::Screen { screen_id, .. } => {
                        prop_assert_eq!(screen_id, format!("s{expected_idx}"));
                    }
                    _ => prop_assert!(false, "expected Screen selection"),
                }
            }
        }
    }

    // Exhaustive Stateright BFS model checking over actual `evaluate_schedule`
    // transitions (`INV-SCHED-01`, `INV-SCHED-02`, `INV-SCHED-06`).
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct SchedulerBfsState {
        cursor: usize,
        alert_active: bool,
        last_state: Option<SchedulerState>,
        last_refresh: u32,
        served_mask: u8,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    enum SchedulerBfsAction {
        Wake,
        PinAlert,
        ClearAlert,
    }

    struct SchedulerBfsModel {
        screen_count: usize,
    }

    impl Model for SchedulerBfsModel {
        type State = SchedulerBfsState;
        type Action = SchedulerBfsAction;

        fn init_states(&self) -> Vec<Self::State> {
            vec![SchedulerBfsState {
                cursor: 0,
                alert_active: false,
                last_state: None,
                last_refresh: 900,
                served_mask: 0,
            }]
        }

        fn actions(&self, state: &Self::State, actions: &mut Vec<Self::Action>) {
            actions.push(SchedulerBfsAction::Wake);
            if !state.alert_active {
                actions.push(SchedulerBfsAction::PinAlert);
            } else {
                actions.push(SchedulerBfsAction::ClearAlert);
            }
        }

        fn next_state(
            &self,
            last_state: &Self::State,
            action: Self::Action,
        ) -> Option<Self::State> {
            let mut next = last_state.clone();
            match action {
                SchedulerBfsAction::PinAlert => {
                    next.alert_active = true;
                }
                SchedulerBfsAction::ClearAlert => {
                    next.alert_active = false;
                }
                SchedulerBfsAction::Wake => {
                    let now = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap();
                    let items: Vec<PlaylistItem> = (0..self.screen_count)
                        .map(|i| mk_item(&format!("i{i}"), &format!("s{i}"), i as i64, None, None))
                        .collect();
                    let alerts = if last_state.alert_active {
                        vec![mk_alert(
                            "a1",
                            None,
                            AlertSeverity::Critical,
                            1_700_000_000,
                            None,
                        )]
                    } else {
                        vec![]
                    };
                    let input = ScheduleInput {
                        device_id: "dev-1".to_owned(),
                        now_local: now,
                        default_refresh_secs: 900,
                        quiet_window: TimeWindow {
                            start_hour: Some(22),
                            end_hour: Some(6),
                        },
                        quiet_refresh_secs: 3600,
                        cursor_index: last_state.cursor,
                        playlist_items: items,
                        alert_pins: alerts,
                    };
                    let decision = evaluate_schedule(&input);
                    next.cursor = decision.next_cursor_index;
                    next.last_state = Some(decision.state);
                    next.last_refresh = decision.refresh_rate_secs;
                    if let ScheduleSelection::Screen { screen_id, .. } = decision.selection
                        && let Some(idx) = screen_id
                            .strip_prefix('s')
                            .and_then(|n| n.parse::<u8>().ok())
                    {
                        next.served_mask |= 1 << idx;
                    }
                }
            }
            Some(next)
        }

        fn properties(&self) -> Vec<Property<Self>> {
            vec![
                Property::<Self>::always("INV-SCHED-01 alert refresh cap", |_, s| {
                    if s.last_state == Some(SchedulerState::AlertOverride) {
                        s.last_refresh <= ALERT_MAX_REFRESH_SECS
                    } else {
                        true
                    }
                }),
                Property::<Self>::always("cursor stays within screen bounds", |m, s| {
                    s.cursor < m.screen_count
                }),
                Property::<Self>::sometimes(
                    "INV-SCHED-06 all eligible screens reachable",
                    |m, s| s.served_mask == (1u8 << m.screen_count) - 1,
                ),
            ]
        }
    }

    #[test]
    fn model_stateright_scheduler_bfs_passes() {
        let checker = SchedulerBfsModel { screen_count: 3 }
            .checker()
            .spawn_bfs()
            .join();
        checker.assert_properties();
    }
}
