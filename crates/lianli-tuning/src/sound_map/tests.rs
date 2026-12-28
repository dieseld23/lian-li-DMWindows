use super::*;

fn tone(hz: f32) -> Tone {
    Tone {
        hz,
        prominence_db: 12.0,
    }
}

#[test]
fn only_a_pitch_that_keeps_to_the_speed_is_the_parts_own() {
    let found = following(&[
        (1200.0, vec![tone(180.0), tone(500.0)]),
        (2000.0, vec![tone(300.0), tone(500.0)]),
    ]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!((found[0].per_turn - 9.0).abs() < 0.01);
    assert_eq!(found[0].hz, 300.0);
}

#[test]
fn a_pitch_heard_at_one_speed_only_is_nobodys() {
    assert_eq!(
        following(&[(1200.0, vec![]), (2000.0, vec![tone(300.0)])]),
        []
    );
}

#[test]
fn too_little_heard_says_nothing_about_the_slowest_speed() {
    assert_eq!(
        at_its_slowest(220.0, &[(1000.0, 1e-8, 0.2), (2000.0, 1e-7, 3.0)]),
        None
    );
}
