use pi_coding_agent::cli::server_load::MachineLoadSampler;

#[cfg(target_os = "linux")]
#[test]
fn linux_sampler_returns_whole_percentages() {
    let mut sampler = MachineLoadSampler::new();
    for _ in 0..2 {
        let load = sampler
            .sample()
            .expect("Linux procfs load sample succeeds")
            .expect("Linux procfs load is available");
        for percentage in [load.cpu, load.memory] {
            assert!(percentage.is_finite());
            assert_eq!(percentage.fract(), 0.0);
            assert!((0.0..=100.0).contains(&percentage));
        }
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_platforms_do_not_report_load() {
    let mut sampler = MachineLoadSampler::new();
    assert!(
        sampler
            .sample()
            .expect("unsupported platform is not an error")
            .is_none()
    );
}
