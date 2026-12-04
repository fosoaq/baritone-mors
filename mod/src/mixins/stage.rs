// baritone, the mod. LGPL-3.0-or-later, see CREDITS.md.
// The path and the goal, drawn at the end of the world view.
fn baritone_stage(stage: mod_api::RenderLevelStage, draw: &mut horizon_client::world_geometry::WorldGeometry) {
    crate::game::baritone_runtime::on_stage(stage, draw);
}
