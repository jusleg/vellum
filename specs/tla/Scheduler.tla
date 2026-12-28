----------------------------- MODULE Scheduler -----------------------------
(*
 * Bounded formal model of Vellum's Smart Scheduler (SPEC.md §6, docs/verification.md §2).
 *
 * Scope:
 *   - 1 device, 2 enabled screens ("screen_0", "screen_1"), cursor in {0, 1}
 *   - 3 alert slots covering severity (critical vs warn) and scope (device vs global)
 *   - Representative local hours {5, 12, 22} exercising midnight-wrap quiet hours [22, 6)
 *   - Verifies INV-FW-01, INV-SCHED-01, INV-SCHED-02, INV-SCHED-03, INV-SCHED-04,
 *     and temporal liveness INV-SCHED-06 under weak fairness WF_vars(Wake).
 *)

EXTENDS Integers, FiniteSets

CONSTANTS
    DEFAULT_REFRESH,
    ALERT_MAX_REFRESH,
    QUIET_REFRESH,
    QUIET_START,
    QUIET_END

AlertIds == {"alert_crit_dev", "alert_crit_global", "alert_warn_dev"}
ScreenIds == {"screen_0", "screen_1"}
Decisions == {"none"} \cup AlertIds \cup ScreenIds
Hours == {5, 12, 22}

Min(a, b) == IF a <= b THEN a ELSE b

(* Midnight-wrap half-open interval [QUIET_START, QUIET_END) — matches vellum-core hour_in_window *)
InQuietHours(h) ==
    IF QUIET_START = QUIET_END THEN FALSE
    ELSE IF QUIET_START < QUIET_END THEN (h >= QUIET_START /\ h < QUIET_END)
    ELSE (h >= QUIET_START \/ h < QUIET_END)

(* Independent numeric priority specification for INV-SCHED-03:
   critical (2) > warn (1), then device-specific (1) > global (0). *)
AlertPriority(a) ==
    CASE a = "alert_crit_dev"    -> 5
      [] a = "alert_crit_global" -> 4
      [] a = "alert_warn_dev"    -> 3
      [] OTHER                   -> 0

ScreenForCursor(c) ==
    IF c = 0 THEN "screen_0" ELSE "screen_1"

VARIABLES
    cursor,          \* Current persisted playlist cursor_index in {0, 1}
    prevCursor,      \* Cursor observed immediately before the last Wake
    activeAlerts,    \* Subset of AlertIds currently active and unexpired
    wakeAlerts,      \* Snapshot of activeAlerts observed at the last Wake
    hour,            \* Current resolved device local hour in Hours
    wakeHour,        \* Snapshot of hour observed at the last Wake
    lastDecision,    \* Last served item ("none", an AlertId, or a ScreenId)
    lastRefresh,     \* Last emitted refresh_rate in seconds
    wasAlertWake,    \* TRUE iff the last Wake entered AlertOverride
    updateFirmware,  \* Always FALSE (INV-FW-01)
    resetFirmware    \* Always FALSE (INV-FW-01)

vars == <<
    cursor, prevCursor, activeAlerts, wakeAlerts,
    hour, wakeHour, lastDecision, lastRefresh,
    wasAlertWake, updateFirmware, resetFirmware
>>

TypeOK ==
    /\ cursor \in {0, 1}
    /\ prevCursor \in {0, 1}
    /\ activeAlerts \subseteq AlertIds
    /\ wakeAlerts \subseteq AlertIds
    /\ hour \in Hours
    /\ wakeHour \in Hours
    /\ lastDecision \in Decisions
    /\ lastRefresh \in {DEFAULT_REFRESH, Min(DEFAULT_REFRESH, ALERT_MAX_REFRESH), QUIET_REFRESH}
    /\ wasAlertWake \in BOOLEAN
    /\ updateFirmware \in BOOLEAN
    /\ resetFirmware \in BOOLEAN

Init ==
    /\ cursor = 0
    /\ prevCursor = 0
    /\ activeAlerts = {}
    /\ wakeAlerts = {}
    /\ hour = 12
    /\ wakeHour = 12
    /\ lastDecision = "none"
    /\ lastRefresh = DEFAULT_REFRESH
    /\ wasAlertWake = FALSE
    /\ updateFirmware = FALSE
    /\ resetFirmware = FALSE

PinAlert(a) ==
    /\ a \in AlertIds
    /\ a \notin activeAlerts
    /\ activeAlerts' = activeAlerts \cup {a}
    /\ UNCHANGED <<cursor, prevCursor, wakeAlerts, hour, wakeHour,
                   lastDecision, lastRefresh, wasAlertWake, updateFirmware, resetFirmware>>

ClearAlert(a) ==
    /\ a \in activeAlerts
    /\ activeAlerts' = activeAlerts \ {a}
    /\ UNCHANGED <<cursor, prevCursor, wakeAlerts, hour, wakeHour,
                   lastDecision, lastRefresh, wasAlertWake, updateFirmware, resetFirmware>>

ExpireAlert(a) ==
    /\ a \in activeAlerts
    /\ activeAlerts' = activeAlerts \ {a}
    /\ UNCHANGED <<cursor, prevCursor, wakeAlerts, hour, wakeHour,
                   lastDecision, lastRefresh, wasAlertWake, updateFirmware, resetFirmware>>

ChangeHour(h) ==
    /\ h \in Hours
    /\ h # hour
    /\ hour' = h
    /\ UNCHANGED <<cursor, prevCursor, activeAlerts, wakeAlerts, wakeHour,
                   lastDecision, lastRefresh, wasAlertWake, updateFirmware, resetFirmware>>

Wake ==
    /\ prevCursor' = cursor
    /\ wakeAlerts' = activeAlerts
    /\ wakeHour' = hour
    /\ updateFirmware' = FALSE
    /\ resetFirmware' = FALSE
    /\ IF activeAlerts # {} THEN
           /\ wasAlertWake' = TRUE
           /\ cursor' = cursor \* INV-SCHED-02: alert override preserves cursor
           /\ lastRefresh' = Min(DEFAULT_REFRESH, ALERT_MAX_REFRESH) \* INV-SCHED-01
           /\ lastDecision' =
                IF "alert_crit_dev" \in activeAlerts THEN "alert_crit_dev"
                ELSE IF "alert_crit_global" \in activeAlerts THEN "alert_crit_global"
                ELSE "alert_warn_dev"
       ELSE
           /\ wasAlertWake' = FALSE
           /\ lastDecision' = ScreenForCursor(cursor)
           /\ cursor' = (cursor + 1) % 2
           /\ lastRefresh' =
                IF InQuietHours(hour) THEN QUIET_REFRESH ELSE DEFAULT_REFRESH
    /\ UNCHANGED <<activeAlerts, hour>>

Next ==
    \/ Wake
    \/ \E a \in AlertIds : PinAlert(a)
    \/ \E a \in AlertIds : ClearAlert(a)
    \/ \E a \in AlertIds : ExpireAlert(a)
    \/ \E h \in Hours : ChangeHour(h)

Spec == Init /\ [][Next]_vars /\ WF_vars(Wake)

(* ------------------------------------------------------------------------- *)
(* Safety Invariants                                                         *)
(* ------------------------------------------------------------------------- *)

\* INV-FW-01: Never emit firmware update or reset flags.
InvFw01 ==
    /\ updateFirmware = FALSE
    /\ resetFirmware = FALSE

\* INV-SCHED-01: Active alert preempts playlist and caps refresh_rate <= min(default, 300).
InvSched01 ==
    wasAlertWake =>
        /\ lastDecision \in AlertIds
        /\ lastRefresh <= Min(DEFAULT_REFRESH, ALERT_MAX_REFRESH)

\* INV-SCHED-02: Alert preemption never advances playlist.cursor_index.
InvSched02 ==
    wasAlertWake => (cursor = prevCursor)

\* INV-SCHED-03: Winning alert maximizes numeric severity rank then device-scope rank.
InvSched03 ==
    wasAlertWake =>
        /\ lastDecision \in wakeAlerts
        /\ \A other \in wakeAlerts : AlertPriority(lastDecision) >= AlertPriority(other)

\* INV-SCHED-04: Non-alert wakes honor midnight-wrapping quiet hours refresh rate.
InvSched04 ==
    (~wasAlertWake /\ lastDecision # "none") =>
        lastRefresh = IF InQuietHours(wakeHour) THEN QUIET_REFRESH ELSE DEFAULT_REFRESH

(* ------------------------------------------------------------------------- *)
(* Temporal Liveness Property                                                *)
(* ------------------------------------------------------------------------- *)

\* INV-SCHED-06: With no permanent alert, every eligible screen is served infinitely often.
InvSched06 ==
    (<>[](activeAlerts = {})) =>
        /\ []<>(lastDecision = "screen_0")
        /\ []<>(lastDecision = "screen_1")

=============================================================================
