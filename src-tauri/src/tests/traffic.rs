use super::*;

#[test]
fn accumulates_totals_and_caps_history() {
    let mut state = TrafficState::default();
    for _ in 0..HISTORY_LEN + 5 {
        state.record(Sample { up: 1, down: 2 });
    }
    let (current, history) = state.snapshot();
    assert_eq!(current.total_up, (HISTORY_LEN + 5) as u64);
    assert_eq!(current.total_down, 2 * (HISTORY_LEN + 5) as u64);
    assert_eq!(history.len(), HISTORY_LEN);
}

#[test]
fn recent_downstream_traffic_marks_tunnel_active_within_window() {
    let mut state = TrafficState::default();
    let t0 = Instant::now();
    // Tiny trickle below threshold does not count as proof of life.
    state.record_at(Sample { up: 1024, down: 64 }, t0);
    assert!(!state.active_within(Duration::from_secs(15), t0));

    // Real downstream traffic counts within the grace window, then expires.
    let t1 = t0 + Duration::from_secs(1);
    state.record_at(Sample { up: 0, down: ACTIVE_DOWN_THRESHOLD }, t1);
    assert!(state.active_within(Duration::from_secs(15), t1 + Duration::from_secs(10)));
    assert!(!state.active_within(Duration::from_secs(15), t1 + Duration::from_secs(20)));
}
