// Only the jump, for the pillar trial. Runs with a screen open too (measured by input-probe).
fn baritone_bp_movement(mut keys: horizon_client::sprint::Keys) -> horizon_client::sprint::Keys {
    use crate::game::baritone_bp as m;
    if m::intent().jump {
        keys.jump = true;
    }
    keys
}
