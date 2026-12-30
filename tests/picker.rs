#[test]
fn discovery_discards_input_and_cancels_on_interrupt_or_disconnect() {
    // Reuse the PTY harness without running any startup benchmarks.
    let status = std::process::Command::new("python3")
        .args([
            "-I",
            "scripts/bench_picker.py",
            "--check",
            env!("CARGO_BIN_EXE_lu-cleaner"),
        ])
        .status()
        .expect("run the picker PTY checks with python3");
    assert!(status.success(), "picker PTY checks failed: {status}");
}
