// /baritonebp starts the trials (the driver has built the platform and set survival by then).
fn baritone_bp_command(command: &str, ran: &mut bool) {
    use crate::game::baritone_bp as m;
    if command.trim() != "baritonebp" || !m::enabled() {
        return;
    }
    *ran = true;
    m::start();
}
