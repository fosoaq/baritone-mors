// baritone, the mod. LGPL-3.0-or-later, see CREDITS.md.
// The keys the game read, then what a running path wants instead. Does nothing while no path runs.
fn baritone_movement(keys: horizon_client::sprint::Keys) -> horizon_client::sprint::Keys {
    crate::game::baritone_runtime::on_keys(keys)
}
