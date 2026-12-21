fn main() {
    // application icon (resource id 1 is what the window and taskbar use)
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/streamtube.rc");
        println!("cargo:rerun-if-changed=assets/streamtube.ico");
        println!("cargo:rerun-if-changed=assets/accent");
        println!("cargo:rerun-if-changed=third_party/mpv/libmpv-2.dll");
        println!("cargo:rerun-if-changed=third_party/vulkan/vulkan-1.dll");
        println!("cargo:rerun-if-changed=assets/licenses/libmpv-LICENSE.txt");
        println!("cargo:rerun-if-changed=assets/licenses/vulkan-LICENSE.txt");
        println!("cargo:rerun-if-env-changed=STREAMTUBE_SKIP_DLL_FETCH");
        let _ = embed_resource::compile("assets/streamtube.rc", embed_resource::NONE);
        windows_dlls::ensure_runtime_dlls();
    }
}

#[cfg(windows)]
mod windows_dlls {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const MPV_URL: &str = "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261111/mpv-dev-x86_64-20261111-git-bcde6b93cc.7z";
    const MPV_SHA256: &str = "273c079b11ea5575822f972756f4c9a71149a5c10130353abeb8586738938452";

    pub fn ensure_runtime_dlls() {
        let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") else {
            return;
        };
        let manifest = PathBuf::from(manifest_dir);
        let skip_fetch = std::env::var_os("STREAMTUBE_SKIP_DLL_FETCH").is_some()
            || std::env::var_os("CI").is_some()
            || std::env::var_os("GITHUB_ACTIONS").is_some();

        let mpv_dll = ensure_libmpv(&manifest, skip_fetch);
        let vulkan_dll = ensure_vulkan(&manifest);
        let mpv_lic = ensure_license(
            &manifest.join("assets").join("licenses").join("libmpv-LICENSE.txt"),
            &manifest.join("third_party").join("mpv").join("LICENSE.txt"),
        );
        let vulkan_lic = ensure_license(
            &manifest.join("assets").join("licenses").join("vulkan-LICENSE.txt"),
            &manifest.join("third_party").join("vulkan").join("LICENSE.txt"),
        );

        if let Some(target_dir) = target_profile_dir() {
            if let Some(src) = mpv_dll {
                copy_if_different(&src, &target_dir.join("libmpv-2.dll"));
                if let Some(lic) = mpv_lic {
                    copy_if_different(&lic, &target_dir.join("libmpv-LICENSE.txt"));
                }
            }
            if let Some(src) = vulkan_dll {
                let vk_dir = target_dir.join("vulkan");
                copy_if_different(&src, &vk_dir.join("vulkan-1.dll"));
                if let Some(lic) = vulkan_lic {
                    copy_if_different(&lic, &vk_dir.join("LICENSE.txt"));
                }
            }
        }
    }

    fn ensure_license(canonical: &Path, third_party_dst: &Path) -> Option<PathBuf> {
        if third_party_dst.is_file() {
            return Some(third_party_dst.to_path_buf());
        }
        if canonical.is_file() {
            copy_if_different(canonical, third_party_dst);
            if third_party_dst.is_file() {
                return Some(third_party_dst.to_path_buf());
            }
            return Some(canonical.to_path_buf());
        }
        None
    }

    fn target_profile_dir() -> Option<PathBuf> {
        let out_dir = PathBuf::from(std::env::var_os("OUT_DIR")?);
        // OUT_DIR = <target>/<profile>/build/<crate>-<hash>/out
        out_dir.ancestors().nth(3).map(Path::to_path_buf)
    }

    fn copy_if_different(src: &Path, dst: &Path) {
        if !src.is_file() {
            return;
        }
        let same_size = std::fs::metadata(src)
            .ok()
            .zip(std::fs::metadata(dst).ok())
            .is_some_and(|(a, b)| a.len() == b.len());
        if same_size {
            return;
        }
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::copy(src, dst);
    }

    fn find_in_path(filename: &str) -> Option<PathBuf> {
        let path_var = std::env::var_os("PATH")?;
        std::env::split_paths(&path_var)
            .map(|dir| dir.join(filename))
            .find(|p| p.is_file())
    }

    fn ensure_libmpv(manifest: &Path, skip_fetch: bool) -> Option<PathBuf> {
        let dst = manifest.join("third_party").join("mpv").join("libmpv-2.dll");
        if dst.is_file() {
            return Some(dst);
        }

        // 1. Search local machine (PATH and common mpv install directories)
        let mut local_candidates: Vec<PathBuf> = Vec::new();
        if let Some(p) = find_in_path("libmpv-2.dll") {
            local_candidates.push(p);
        }
        local_candidates.push(PathBuf::from(r"C:\Program Files\mpv\libmpv-2.dll"));
        local_candidates.push(PathBuf::from(r"C:\mpv\libmpv-2.dll"));
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
            local_candidates.push(PathBuf::from(local_app).join("Programs").join("mpv").join("libmpv-2.dll"));
        }
        if let Some(found) = local_candidates.into_iter().find(|p| p.is_file()) {
            copy_if_different(&found, &dst);
            if dst.is_file() {
                return Some(dst);
            }
        }

        if skip_fetch {
            return None;
        }

        // 2. Download pinned shinchiro mpv-dev archive, verify SHA-256, extract libmpv-2.dll
        let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_else(|| std::env::temp_dir().into_os_string()));
        let archive = out_dir.join("mpv-dev.7z");
        println!("cargo:warning=third_party/mpv/libmpv-2.dll not found — downloading pinned libmpv from GitHub…");

        const DL_SCRIPT: &str = "\
            $ErrorActionPreference = 'Stop'; \
            [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
            Invoke-WebRequest -Uri $env:ST_MPV_URL -OutFile $env:ST_MPV_ARCHIVE; \
            $h = (Get-FileHash -LiteralPath $env:ST_MPV_ARCHIVE -Algorithm SHA256).Hash.ToLower(); \
            if ($h -ne $env:ST_MPV_SHA256) { \
                Remove-Item -Force -LiteralPath $env:ST_MPV_ARCHIVE -ErrorAction SilentlyContinue; \
                throw \"SHA256 mismatch: $h\" \
            }";
        let dl_ok = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", DL_SCRIPT])
            .env("ST_MPV_URL", MPV_URL)
            .env("ST_MPV_ARCHIVE", &archive)
            .env("ST_MPV_SHA256", MPV_SHA256)
            .status()
            .is_ok_and(|s| s.success());
        if !dl_ok {
            println!(
                "cargo:warning=Could not auto-download libmpv-2.dll. Download mpv-dev-x86_64 from shinchiro/mpv-winbuild-cmake and place libmpv-2.dll in third_party/mpv/ (set STREAMTUBE_SKIP_DLL_FETCH=1 to silence)."
            );
            let _ = std::fs::remove_file(&archive);
            return None;
        }

        let dst_dir = dst.parent().unwrap();
        let _ = std::fs::create_dir_all(dst_dir);
        let extracted = extract_libmpv(&archive, dst_dir) && dst.is_file();
        let _ = std::fs::remove_file(&archive);
        if extracted {
            Some(dst)
        } else {
            println!(
                "cargo:warning=Downloaded libmpv archive but could not extract .7z (install 7-Zip or use Windows 11 tar). Place libmpv-2.dll manually in third_party/mpv/."
            );
            None
        }
    }

    fn extract_libmpv(archive: &Path, dst_dir: &Path) -> bool {
        // Try 7z first (PATH or standard install locations)
        let seven_z_bins = [
            PathBuf::from("7z.exe"),
            PathBuf::from(r"C:\Program Files\7-Zip\7z.exe"),
            PathBuf::from(r"C:\Program Files (x86)\7-Zip\7z.exe"),
        ];
        for bin in seven_z_bins {
            let out_arg = format!("-o{}", dst_dir.display());
            if let Ok(st) = Command::new(&bin)
                .args(["e", "-y"])
                .arg(archive)
                .args(["libmpv-2.dll", &out_arg])
                .status()
                && st.success()
            {
                return true;
            }
        }
        // Fallback: Windows 11 built-in bsdtar supports .7z natively
        Command::new("tar.exe")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(dst_dir)
            .arg("libmpv-2.dll")
            .status()
            .is_ok_and(|s| s.success())
    }

    fn ensure_vulkan(manifest: &Path) -> Option<PathBuf> {
        let dst = manifest.join("third_party").join("vulkan").join("vulkan-1.dll");
        if dst.is_file() {
            return Some(dst);
        }

        // Search System32, VULKAN_SDK, and PATH
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(sys_root) = std::env::var_os("SystemRoot") {
            candidates.push(PathBuf::from(sys_root).join("System32").join("vulkan-1.dll"));
        }
        if let Some(sdk) = std::env::var_os("VULKAN_SDK") {
            candidates.push(PathBuf::from(sdk).join("Bin").join("vulkan-1.dll"));
        }
        if let Some(p) = find_in_path("vulkan-1.dll") {
            candidates.push(p);
        }
        if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
            copy_if_different(&found, &dst);
            if dst.is_file() {
                return Some(dst);
            }
        }

        println!(
            "cargo:warning=vulkan-1.dll not found on this machine. Install GPU drivers or Vulkan Runtime if libmpv fails to load."
        );
        None
    }
}
