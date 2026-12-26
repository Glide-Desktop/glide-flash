pub use glide_sdk::Lang;

glide_sdk::catalogue! {
    AppName => "Flash", "Запис носіїв";
    AppTitle => "Glide Flash", "Запис носіїв";
    Maximize => "Maximize", "Розгорнути";
    CloseWindow => "Close", "Закрити";

    // Menus & toolbar
    MenuFile => "File", "Файл";
    MenuMode => "Mode", "Режим";
    OpenImage => "Open Image…", "Відкрити образ…";
    RefreshDrives => "Refresh Drives", "Оновити носії";
    ComputeSha256 => "Compute Image SHA-256", "Обчислити SHA-256 образу";
    Quit => "Quit", "Вийти";

    // Mode names
    ModeAuto => "Auto", "Авто";
    ModeAutoMenu => "Auto-detect", "Автовизначення";
    ModeLinuxRaw => "Linux / Raw (dd)", "Linux / Raw (dd)";
    ModeWindowsUefi => "Windows 10/11 (UEFI)", "Windows 10/11 (UEFI)";
    ModeWindowsUefiMenu => "Windows 10/11 Bootable USB (UEFI)", "Завантажувальна флешка Windows 10/11 (UEFI)";

    // Step 1: Source image
    SourceImageTitle => "System Image", "Образ системи";
    ChooseImage => "Choose Image…", "Вибрати образ…";
    ChooserTitle => "Choose an OS image", "Виберіть образ системи";
    ChooserAccept => "Open", "Відкрити";
    EnterPath => "Path", "Шлях";
    ManualPathPlaceholder => "/path/to/image.iso or .img", "/шлях/до/образу.iso або .img";
    LoadPath => "Load", "Завантажити";
    Clear => "Clear", "Очистити";
    EmptyImageTitle => "Select an OS image to flash", "Виберіть образ ОС для запису";
    EmptyImageBody => "Supports Linux hybrid ISOs, raw disk images (.img / .raw), and Windows 10/11 installer ISOs.", "Підтримує гібридні ISO Linux, raw-образи дисків (.img / .raw) та інсталяційні ISO Windows 10/11.";
    InspectingImage => "Inspecting image…", "Аналіз образу…";

    // Image kinds
    KindWindowsLargeWim => "Windows 10/11 Installer ISO (WIM > 4 GiB · GPT FAT32 + NTFS)", "Інсталятор Windows 10/11 ISO (WIM > 4 ГБ · GPT FAT32 + NTFS)";
    KindWindowsStandard => "Windows Installer ISO (UEFI FAT32)", "Інсталятор Windows ISO (UEFI FAT32)";
    KindLinuxHybrid => "Linux Hybrid ISO (Direct Raw / dd)", "Гібридний ISO Linux (прямий запис / dd)";
    KindRawDisk => "Raw Disk Image (.img / .raw)", "Образ диска (.img / .raw)";
    KindUnknownIso => "ISO 9660 Image", "Образ ISO 9660";

    // Mode descriptions
    WriteModeLabel => "Write mode", "Режим запису";
    DescModeLinuxRaw => "Direct block-level write (dd) followed by partition table sync. Best for Linux ISOs and raw disk images.", "Прямий поблоковий запис (dd) із синхронізацією таблиці розділів. Найкраще для образів Linux і raw-образів дисків.";
    DescModeWindowsLargeWim => "Creates a GPT dual-partition USB: 1 GiB FAT32 UEFI boot partition + NTFS installer partition so install.wim > 4 GiB boots on UEFI PCs.", "Створює GPT-флешку з двома розділами: 1 ГБ FAT32 для UEFI-завантаження + розділ NTFS для інсталятора, щоб install.wim > 4 ГБ завантажувався на UEFI ПК.";
    DescModeWindowsStandard => "Creates a GPT UEFI bootable FAT32 USB partition and extracts the Windows 10/11 installer files.", "Створює GPT-розділ FAT32 із підтримкою UEFI та розпаковує файли інсталятора Windows 10/11.";

    // Options
    VerifyAfterWrite => "Verify after write", "Перевіряти після запису";
    VerifyHintRaw => "Reads back written blocks and compares SHA-256 with the image.", "Зчитує записані блоки та звіряє SHA-256 з образом.";
    VerifyHintWindows => "Reads back the installer files and compares them with the image.", "Зчитує файли інсталятора з носія та звіряє їх з образом.";
    VolumeLabel => "Volume label", "Мітка тому";
    VolumeLabelPlaceholder => "WINDOWS_USB", "WINDOWS_USB" as written;
    Sha256Label => "SHA-256", "SHA-256";
    ComputeHash => "Compute SHA-256", "Обчислити SHA-256";
    ComputingHash => "Computing SHA-256…", "Обчислення SHA-256…";
    CopyHash => "Copy", "Копіювати";
    HashCopied => "SHA-256 copied to clipboard", "SHA-256 скопійовано в буфер обміну";
    HashFailed => "Failed to compute SHA-256", "Не вдалося обчислити SHA-256";

    // Step 2: Target drive
    TargetDriveTitle => "Target USB Drive", "Цільовий USB-носій";
    ShowAllDrives => "Show non-removable drives", "Показати незнімні диски";
    SystemDisksLockedNote => "System disks are always locked and cannot be selected.", "Системні диски завжди захищені від вибору та перезапису.";
    ScanningDrives => "Scanning drives…", "Пошук носіїв…";
    NoDrivesTitle => "No USB drives found", "USB-носіїв не знайдено";
    NoDrivesBody => "Insert a USB flash drive or SD card and refresh the list.", "Підключіть USB-флешку або SD-карту й оновіть список.";
    BadgeMounted => "Mounted", "Змонтовано";
    BadgeReadOnly => "Read-only", "Лише читання";
    BadgeSystem => "System disk", "Системний диск";
    BadgeTooSmall => "Too small", "Замалий обсяг";
    BadgeSelected => "Selected", "Вибрано";
    DrivesCountOne => "{n} drive", "{n} носій";
    DrivesCountFew => "{n} drives", "{n} носії";
    DrivesCountMany => "{n} drives", "{n} носіїв";

    // Step 3: Flash & progress
    EraseWarnTitle => "All data on the selected drive will be permanently erased", "Усі дані на вибраному носії буде повністю знищено";
    EraseWarnBody => "Target: {drive} ({size}) · Mode: {mode}", "Носій: {drive} ({size}) · Режим: {mode}";
    FlashButton => "Flash USB Drive", "Записати флешку";
    Cancel => "Cancel", "Скасувати";
    Cancelling => "Cancelling…", "Скасування…";
    Dismiss => "Dismiss", "Сховати";
    FlashAnother => "Done", "Готово";
    ReadyHint => "Select an image and a target USB drive to begin.", "Виберіть образ і цільовий USB-носій, щоб почати.";
    DriveBlockedTooSmall => "The selected drive is smaller than the image.", "Вибраний носій менший за розмір образу.";
    DriveBlockedReadOnly => "The selected drive is write-protected (read-only).", "Вибраний носій захищений від запису.";
    DriveBlockedSystem => "System disks cannot be overwritten.", "Системний диск неможливо перезаписати.";

    // Confirmation dialog
    ConfirmTitle => "Erase drive and write image?", "Стерти носій і записати образ?";
    ConfirmBody => "This will permanently erase all partitions and files on:\n\nDrive: {drive}\nDevice: {path} ({size})\nImage: {image} ({image_size})\nMode: {mode}\n\nThis action cannot be undone.", "Усі розділи та файли на цьому носії буде безповоротно видалено:\n\nНосій: {drive}\nПристрій: {path} ({size})\nОбраз: {image} ({image_size})\nРежим: {mode}\n\nЦю дію неможливо скасувати.";
    ConfirmEraseButton => "Erase & Flash", "Стерти й записати";
    CloseWhileFlashingTitle => "Flashing is in progress", "Триває запис на носій";
    CloseWhileFlashingBody => "Closing now will cancel the write and may leave the USB drive unusable until reformatted.", "Закриття зараз перерве запис і може залишити флешку непридатною до переформатування.";
    StopAndQuit => "Cancel Write & Quit", "Перервати й вийти";
    KeepFlashing => "Keep Writing", "Продовжити запис";

    // Flash phases
    PhasePreparing => "Preparing", "Підготовка";
    PhaseUnmounting => "Unmounting partitions", "Відмонтування розділів";
    PhasePartitioning => "Creating partition table", "Створення таблиці розділів";
    PhaseFormatting => "Formatting filesystems", "Форматування файлових систем";
    PhaseWriting => "Writing image", "Запис образу";
    PhaseSyncing => "Syncing buffers", "Синхронізація буферів";
    PhaseVerifying => "Verifying written data", "Перевірка записаних даних";
    PhaseCompleted => "Flash complete", "Запис завершено";
    PhaseFailed => "Flash failed", "Помилка запису";

    // Results & toasts
    FlashSuccessToast => "USB drive flashed successfully", "Флешку успішно записано";
    FlashSuccessBody => "The drive is ready to boot. You can safely eject it now.", "Носій готовий до завантаження. Тепер його можна безпечно витягти.";
    VerifiedSha256 => "Verified SHA-256", "Підтверджений SHA-256";
    FlashCancelled => "Flashing was cancelled", "Запис скасовано";
    ImageLoadFailed => "Could not inspect image", "Не вдалося прочитати образ";
    DrivesLoadFailed => "Could not list drives", "Не вдалося отримати список носіїв";
}

#[must_use]
pub fn plural(lang: Lang, count: u64, [one, few, many]: [Key; 3]) -> String {
    let template = match lang.plural(count) {
        glide_app::i18n::Plural::One => one,
        glide_app::i18n::Plural::Few => few,
        glide_app::i18n::Plural::Many => many,
    }
    .text(lang);
    template.replace("{n}", &count.to_string())
}

#[must_use]
pub fn format_speed(bps: u64, lang: Lang) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let v = bps as f64;
    if v >= GIB {
        format!("{:.2} {}", v / GIB, lang.pick("ГБ/с", "GB/s"))
    } else if v >= MIB {
        format!("{:.1} {}", v / MIB, lang.pick("МБ/с", "MB/s"))
    } else if v >= KIB {
        format!("{:.0} {}", v / KIB, lang.pick("КБ/с", "KB/s"))
    } else {
        format!("{bps} {}", lang.pick("Б/с", "B/s"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_formatting_uses_localized_units() {
        assert_eq!(format_speed(500, Lang::En), "500 B/s");
        assert_eq!(format_speed(2048, Lang::En), "2 KB/s");
        assert_eq!(format_speed(50 * 1024 * 1024, Lang::En), "50.0 MB/s");
        assert_eq!(format_speed(50 * 1024 * 1024, Lang::Uk), "50.0 МБ/с");
    }

    #[test]
    fn plural_picks_ukrainian_and_english_forms() {
        let forms = [Key::DrivesCountOne, Key::DrivesCountFew, Key::DrivesCountMany];
        assert_eq!(plural(Lang::En, 1, forms), "1 drive");
        assert_eq!(plural(Lang::En, 3, forms), "3 drives");
        assert_eq!(plural(Lang::Uk, 1, forms), "1 носій");
        assert_eq!(plural(Lang::Uk, 3, forms), "3 носії");
        assert_eq!(plural(Lang::Uk, 5, forms), "5 носіїв");
    }
}
