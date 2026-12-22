#![cfg(feature = "desktop")]

use serde_json::Value;
use std::{path::Path, process::Command};

fn render(job: &Path, out: &Path) -> Value {
    let run = Command::new(env!("CARGO_BIN_EXE_animationapp"))
        .arg("--animate")
        .arg(job)
        .arg(out)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let report: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(report["verified"], true);
    assert!(std::fs::metadata(out).unwrap().len() > 1024);
    report
}

#[test]
fn agent_take_replay_and_retake() {
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("arm.animproj");
    let job = Path::new("examples/agent-r15.json");
    let r = render(job, &out);
    assert_eq!(r["retakes"], 1);
    let frames = r["playback"].as_array().unwrap();
    assert_eq!(frames.len(), 5);
    let hand = |i: usize| &frames[i]["ik"]["LeftHand"];
    for (i, frame) in frames.iter().enumerate() {
        assert_eq!(frame["frame"], 3 * i);
        assert!(hand(i)["off_axis"].as_f64().unwrap() < 0.00001);
        let v = &hand(i)["axis"];
        for (j, expected) in [
            std::f64::consts::FRAC_1_SQRT_2,
            0.,
            -std::f64::consts::FRAC_1_SQRT_2,
        ]
        .into_iter()
        .enumerate()
        {
            assert!((v[j].as_f64().unwrap() - expected).abs() < 1e-5);
        }
    }
    let bend = |i| hand(i)["bend_deg"].as_f64().unwrap();
    assert!((bend(1) - 51.775).abs() < 0.01 && bend(1) < bend(0));
    assert!(bend(2) < 0.01 && (bend(3) - 125.).abs() < 0.01 && (bend(4) - bend(0)).abs() < 0.01);
    assert!(hand(3)["residual_m"].as_f64().unwrap() > 0.25);
    let before = std::fs::read(&out).unwrap();
    let retry = Command::new(env!("CARGO_BIN_EXE_animationapp"))
        .arg("--animate")
        .arg(job)
        .arg(&out)
        .output()
        .unwrap();
    assert!(!retry.status.success());
    assert_eq!(std::fs::read(&out).unwrap(), before);
}
#[test]
fn agent_first_r6_and_imported_glb() {
    let tmp = tempfile::tempdir().unwrap();
    let r = render(
        Path::new("examples/agent-r6.json"),
        &tmp.path().join("r6.animproj"),
    );
    assert_eq!(r["playback"][0]["frame"], 0);
    assert!(r["playback"][0]["ik"].as_object().unwrap().is_empty());
    let job = tmp.path().join("test.json");
    std::fs::copy("examples/demo-rig.glb", tmp.path().join("demo.glb")).unwrap();
    std::fs::write(&job,r#"{"rig":"demo.glb","fps":30,"shots":[{"frame":0},{"frame":1,"rotate_deg":{"Hand.L":[10,0,0]}}]}"#).unwrap();
    let r = render(&job, &tmp.path().join("custom.animproj"));
    assert_eq!(r["playback"].as_array().unwrap().len(), 2);
}
