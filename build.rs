use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const LANG_EN_US: u16 = 0x0409;
const MEMFLAGS_ICON: u16 = 0x1010;
const MEMFLAGS_GROUP_ICON: u16 = 0x1030;

fn emit_git_build_identity() {
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=SEKAI_BUILD_GIT_SHA");
    println!("cargo:rerun-if-env-changed=SEKAI_BUILD_GIT_DIRTY");
    if let Ok(head) = fs::read_to_string(".git/HEAD") {
        if let Some(ref_path) = head.trim().strip_prefix("ref: ") {
            println!("cargo:rerun-if-changed=.git/{ref_path}");
        }
    }
    let sha = env::var("SEKAI_BUILD_GIT_SHA")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".to_owned())
        });
    let dirty = match env::var("SEKAI_BUILD_GIT_DIRTY").ok().as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => Command::new("git")
            .args(["status", "--porcelain", "--untracked-files=all"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .is_some_and(|o| !o.stdout.is_empty()),
    };
    println!("cargo:rustc-env=SEKAI_GIT_SHA={sha}");
    println!(
        "cargo:rustc-env=SEKAI_GIT_DIRTY={}",
        if dirty { "1" } else { "0" }
    );
}

fn main() {
    println!("cargo:rerun-if-changed=assets/favicon.ico");
    emit_git_build_identity();

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }

    let ico = fs::read("assets/favicon.ico").expect("failed to read assets/favicon.ico");
    let res = build_windows_icon_res(&ico);

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("missing OUT_DIR"));
    let res_path = out_dir.join("sekai_icon.res");
    fs::write(&res_path, res).expect("failed to write sekai_icon.res");
    println!("cargo:rustc-link-arg-bin=sekai={}", res_path.display());
}

/// Converts a standard `.ico` file into a Win32 `.res` binary containing
/// `RT_ICON` entries (`1..=N`) and an `RT_GROUP_ICON` entry (`1`).
///
/// Format reference: Microsoft Learn, "Resource File Formats" (`RESOURCEHEADER`,
/// `NEWHEADER`, and `GRPICONDIRENTRY` / `RESDIR`).
fn build_windows_icon_res(ico: &[u8]) -> Vec<u8> {
    assert!(
        ico.len() >= 6,
        "favicon.ico is too short for ICONDIR header"
    );
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let icon_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    assert!(
        reserved == 0 && icon_type == 1 && count > 0,
        "assets/favicon.ico must be a non-empty ICO file"
    );

    let dir_end = 6 + usize::from(count) * 16;
    assert!(
        ico.len() >= dir_end,
        "favicon.ico is truncated inside ICONDIRENTRY table"
    );

    let mut out = Vec::with_capacity(ico.len() + 512);
    // Standard 32-byte empty resource header required at offset 0 of every 32-bit .res file.
    push_res_header(&mut out, 0, 0, 0, 0, 0);

    let mut group = Vec::with_capacity(6 + usize::from(count) * 14);
    group.extend_from_slice(&ico[0..6]);

    for idx in 0..count {
        let entry_off = 6 + usize::from(idx) * 16;
        let entry = &ico[entry_off..entry_off + 16];
        let bytes_in_res = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let image_offset =
            u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        let image = ico
            .get(image_offset..image_offset + bytes_in_res)
            .expect("favicon.ico image slice out of bounds");

        let icon_id = idx + 1;
        push_res_header(
            &mut out,
            image.len() as u32,
            RT_ICON,
            icon_id,
            MEMFLAGS_ICON,
            LANG_EN_US,
        );
        out.extend_from_slice(image);
        pad_dword(&mut out);

        // GRPICONDIRENTRY copies the first 12 bytes of ICONDIRENTRY and replaces
        // the 4-byte file offset with the 2-byte RT_ICON numeric resource ID.
        group.extend_from_slice(&entry[0..12]);
        group.extend_from_slice(&icon_id.to_le_bytes());
    }

    push_res_header(
        &mut out,
        group.len() as u32,
        RT_GROUP_ICON,
        1,
        MEMFLAGS_GROUP_ICON,
        LANG_EN_US,
    );
    out.extend_from_slice(&group);
    pad_dword(&mut out);
    out
}

fn push_res_header(
    out: &mut Vec<u8>,
    data_size: u32,
    res_type: u16,
    res_name: u16,
    memory_flags: u16,
    language_id: u16,
) {
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_name.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&memory_flags.to_le_bytes());
    out.extend_from_slice(&language_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
}

fn pad_dword(out: &mut Vec<u8>) {
    let rem = out.len() % 4;
    if rem != 0 {
        out.resize(out.len() + (4 - rem), 0);
    }
}
