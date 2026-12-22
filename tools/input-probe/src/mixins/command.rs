// /baritoneprobe starts the trials (the driver has built the platform by then).
fn baritone_probe_command(command: &str, ran: &mut bool) {
    use crate::game::baritone_probe as m;
    if command.trim() != "baritoneprobe" || !m::enabled() {
        return;
    }
    *ran = true;
    m::start();
}
