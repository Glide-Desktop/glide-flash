# Glide Flash

A native OS image and bootable USB drive writer for the Glide desktop, built with Meridian v3 (`glide-sdk`) and a cross-platform flashing engine (`flash-core`) supporting both Linux and Windows hosts.

## Features

- **Automatic Image Detection**: Inspects ISO 9660 volume descriptors, MBR hybrid boot signatures, and Windows installer layouts (`sources/install.wim`, `bootmgr.efi`, `efi/boot/bootx64.efi`) to pick the right flashing method automatically.
- **Linux Hybrid ISOs & Raw Disk Images (`dd`)**: Streams images in 4 MiB chunks directly to the target block device with live transfer speed, partition table sync, and optional SHA-256 read-back verification.
- **Windows 10/11 Bootable USB (UEFI)**:
  - Automatically detects `install.wim` / `install.esd` files larger than 4 GiB.
  - Creates a GPT dual-partition layout — a 1 GiB FAT32 UEFI boot partition (`WBOOT`) plus an NTFS installer partition with a customizable volume label — so modern Windows 10/11 ISOs boot reliably on UEFI PCs without splitting `install.wim`.
  - Uses a single GPT FAT32 partition when all installer files fit within the 4 GiB FAT32 limit.
- **Safety Guards**: System disks (mounted at `/`, `/boot`, `/boot/efi`, `/home`, `/usr`, `/var`, swap, or Windows `IsSystem`/`IsBoot` disks) are always protected and refused by the flashing engine. Destructive writes require an explicit confirmation dialog.
- **On-Demand Privilege Escalation**: Runs unprivileged for browsing and inspection; elevates automatically via `pkexec` (`--flash-worker`) on Linux when writing to a block device.
- **Bilingual Interface**: Complete English and Ukrainian (`uk`) translations following Glide desktop conventions.
- **SHA-256 Checksums**: Compute and copy image SHA-256 hashes before flashing, and verify written drives afterward.

## Workspace Layout

- `crates/flash-core`: Cross-platform flashing, drive enumeration, ISO inspection, and SHA-256 verification engine (supports Linux and Windows targets).
- `crates/glide-flash`: Glide desktop GUI application (`glide-sdk` / Meridian v3) and `--flash-worker` privileged helper entry point.
- `data/`: XDG `.desktop` entry and Arch Linux `PKGBUILD`.

## Building & Testing

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
cargo build --release -p glide-flash
```

## Runtime Dependencies (Linux)

- **Core**: `util-linux` (`lsblk`, `sfdisk`, `wipefs`, `blockdev`), `udisks2`, `polkit` (`pkexec`)
- **Windows 10/11 UEFI USB**: `dosfstools` (`mkfs.vfat`), `ntfs-3g` (`mkfs.ntfs`), `p7zip` (`7z`) or `libarchive` (`bsdtar`)

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
