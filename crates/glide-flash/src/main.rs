use glide_flash::{APP_ID, App, BUS_NAME, parse_worker_arg};

fn main() -> iced::Result {
    if let Some(job_json) = parse_worker_arg(std::env::args().skip(1)) {
        let code = flash_core::run_worker_cli(&job_json);
        std::process::exit(code);
    }

    let settings = glide_sdk::Settings::new(APP_ID)
        .size(1040.0, 660.0)
        .min_size(760.0, 540.0)
        .fonts(glide_sdk::theme::MONO_FONTS)
        .chrome(glide_sdk::Chrome::Own)
        .single_instance(BUS_NAME)
        .path_arguments();
    glide_sdk::run::<App>(settings)
}
