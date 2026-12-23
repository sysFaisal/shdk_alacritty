#![no_main]

use alacritty_terminal::graphics::GraphicsCommand;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = GraphicsCommand::parse(data);
});
