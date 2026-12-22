// The keys the game read, then what the probe wants instead. Records what the game read, to show that the hook runs with a screen open and
// that the game itself gave no movement then.
fn baritone_probe_movement(mut keys: horizon_client::sprint::Keys) -> horizon_client::sprint::Keys {
    use crate::game::baritone_probe as m;
    let mut forward = f32::from(keys.forward) - f32::from(keys.backward);
    let mut strafe = f32::from(keys.left) - f32::from(keys.right);
    let (mut jump, mut sneak) = (keys.jump, keys.shift);
    let (mut sprint, mut suppressed) = (keys.sprint, keys.sprint_suppressed);
    if m::apply_hook(&mut forward, &mut strafe, &mut jump, &mut sneak, &mut sprint, &mut suppressed) {
        keys.forward = forward > 0.0;
        keys.backward = forward < 0.0;
        keys.left = strafe > 0.0;
        keys.right = strafe < 0.0;
        keys.jump = jump;
        keys.shift = sneak;
        keys.sprint = sprint;
        keys.sprint_suppressed = suppressed;
        keys.analog = None;
    }
    keys
}
