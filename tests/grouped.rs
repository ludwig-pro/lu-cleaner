use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn nested_chrome_cache_is_counted_and_removed_once() {
    for trash in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let chrome = home.join("Library/Application Support/Google/Chrome");
        let profile_cache = home.join("Library/Caches/Google/Chrome/Default");
        let caches = [
            chrome.join("extensions_crx_cache"),
            chrome.join("component_crx_cache"),
            chrome.join("Default/DawnGraphiteCache"),
            chrome.join("Default/DawnWebGPUCache"),
            chrome.join("Default/GPUCache"),
            profile_cache.join("Code Cache"),
            profile_cache.join("Cache"),
            chrome.join("GPUPersistentCache/DawnGraphiteCache"),
            chrome.join("GPUPersistentCache/GPUCache"),
        ];
        for cache in &caches {
            fs::create_dir_all(cache).unwrap();
            fs::write(cache.join("data"), [1; 8192]).unwrap();
        }
        fs::write(chrome.join("Default/History"), "keep").unwrap();

        // Ignore any Chrome process on the host. Only this fixture is in scope.
        let output = Command::new(env!("CARGO_BIN_EXE_lu-cleaner"))
            .env_clear()
            .env("HOME", &home)
            .env("LU_NO_UPDATE", "1")
            .current_dir(&home)
            .args([
                "clean",
                "--yes",
                "--json",
                "--kind",
                "browser-chrome-cache",
                "--force",
                "--risk",
                "caution",
            ])
            .arg(format!("--trash={trash}"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let result = &report["results"][0];
        assert_eq!(result["status"], "done", "{report}");
        // Ten catalog matches reduce to eight roots covering nine files.
        assert_eq!(result["item"]["files"], 9);
        assert_eq!(result["item"]["paths"].as_array().unwrap().len(), 8);
        assert!(!chrome.join("GPUPersistentCache").exists());
        assert!(caches.iter().all(|p| !p.exists()));
        assert!(chrome.join("Default/History").is_file());
        if trash {
            assert!(home
                .join(".Trash/GPUPersistentCache/GPUCache/data")
                .is_file());
            assert!(home
                .join(".Trash/GPUPersistentCache/DawnGraphiteCache/data")
                .is_file());
            assert!(home.join(".Trash/GPUCache/data").is_file());
            assert_eq!(report["estimated_freed"], 0);
        }
    }
}
