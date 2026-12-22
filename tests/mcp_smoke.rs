use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::Duration,
};

use serde_json::{Value, json};

struct Client {
    process: Child,
    input: ChildStdin,
    output: Receiver<String>,
    id: u64,
}

impl Client {
    fn start() -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_animationapp"))
            .arg("--headless-mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start MCP binary");
        let input = process.stdin.take().unwrap();
        let output = process.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            process,
            input,
            output: rx,
            id: 0,
        }
    }

    fn write(&mut self, message: Value) {
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.write(json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params }));
        let line = self
            .output
            .recv_timeout(Duration::from_secs(12))
            .expect("MCP reply");
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], self.id);
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({ "name": name, "arguments": args }))
    }

    fn tool(&mut self, name: &str, args: Value) -> Value {
        let result = self.call(name, args);
        assert_ne!(result["isError"], true, "{result}");
        result["structuredContent"].clone()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn distance(a: &Value, b: &Value) -> f64 {
    let squared: f64 = a
        .as_array()
        .unwrap()
        .iter()
        .zip(b.as_array().unwrap())
        .map(|(x, y)| (x.as_f64().unwrap() - y.as_f64().unwrap()).powi(2))
        .sum();
    squared.sqrt()
}

#[test]
fn blender_rig_and_mcp_share_pose_and_edits() {
    let mut client = Client::start();
    let init = client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": { "name": "animationapp-smoke", "version": "1.0" }
        }),
    );
    assert_eq!(init["protocolVersion"], "2025-11-25");
    client.write(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    let tools = client.request("tools/list", json!({}));
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "edit_keys")
    );

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/demo-rig.glb");
    let opened = client.tool("import_glb", json!({ "path": path }));
    assert_eq!(opened["rig"]["joint_count"], 9);
    assert_eq!(opened["rig"]["skin_count"], 1);
    assert_eq!(opened["rig"]["clips"][0]["name"], "Reach");
    let rev = opened["revision"].as_u64().unwrap();
    let rig = client.tool("get_rig", json!({}));
    let joint = |name| -> u64 {
        rig["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["name"] == name)
            .unwrap()["node_id"]
            .as_u64()
            .unwrap()
    };
    let hand_id = joint("Hand.L");
    let root_id = joint("Root");
    let elbow_id = joint("Forearm.L");

    let sampled = client.tool(
        "get_pose",
        json!({ "time_seconds": 0.5, "node_ids": [hand_id] }),
    );
    let seek = client.tool("set_view", json!({ "clip_id": 0, "time_seconds": 0.5 }));
    assert_eq!(seek["time_seconds"], 0.5);
    let at_playhead = client.tool("get_pose", json!({ "node_ids": [hand_id] }));
    assert_eq!(sampled, at_playhead);

    client.tool("set_view", json!({ "clip_id": null, "time_seconds": 0 }));
    let rest = client.tool("get_pose", json!({ "node_ids": [hand_id, root_id] }));
    let hand = &rest["joints"][0];
    assert_eq!(hand["parent_id"], elbow_id);
    assert!(
        distance(&hand["world_translation"], &json!([1.02, 0.89, 0.0])) < 0.0001,
        "{hand}"
    );
    assert!(
        distance(
            &hand["world_translation"],
            &sampled["joints"][0]["world_translation"]
        ) > 0.15
    );

    let mut translation = rest["joints"][1]["local"]["translation"].clone();
    translation[0] = json!(translation[0].as_f64().unwrap() + 0.25);
    let bad = client.call(
        "set_pose",
        json!({ "revision": rev, "edits": [
        {"node_id": root_id, "translation": translation}, {"node_id": 99999, "scale": [2, 2, 2]}
    ] }),
    );
    assert_eq!(bad["isError"], true);
    assert_eq!(
        client.tool("get_pose", json!({ "node_ids": [hand_id, root_id] })),
        rest
    );

    let changed = client.tool(
        "set_pose",
        json!({ "revision": rev, "edits": [
        {"node_id": root_id, "translation": translation}
    ] }),
    );
    let new_rev = changed["revision"].as_u64().unwrap();
    assert_eq!(new_rev, rev + 1);
    let pose = client.tool("get_pose", json!({ "node_ids": [hand_id] }));
    assert!(
        (distance(
            &hand["world_translation"],
            &pose["joints"][0]["world_translation"]
        ) - 0.25)
            .abs()
            < 0.0001
    );
    assert_eq!(
        client.call("clear_pose", json!({ "revision": rev }))["isError"],
        true
    );
    client.tool("clear_pose", json!({ "revision": new_rev }));
    assert_eq!(
        client.tool("get_pose", json!({ "node_ids": [hand_id, root_id] }))["joints"],
        rest["joints"]
    );
}

impl Client {
    fn initialize(&mut self) {
        self.request(
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "animationapp-smoke", "version": "1"}}),
        );
        self.write(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }

    fn joint(&mut self, name: &str) -> u64 {
        self.tool("get_rig", json!({}))["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["name"] == name)
            .unwrap()["node_id"]
            .as_u64()
            .unwrap()
    }
}

fn demo() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/demo-rig.glb")
}

#[test]
fn persists_key_edits_and_handles_batch_history() {
    let mut client = Client::start();
    client.initialize();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.glb");
    std::fs::copy(demo(), &source).unwrap();
    let opened = client.tool("import_glb", json!({"path": source}));
    let node = client.joint("Root");
    let created = client.tool(
        "create_clip",
        json!({"revision": opened["revision"], "name": "Authored", "duration_seconds": 1}),
    );
    let clip = &created["created_clip_id"];
    let edited = client.tool("edit_keys", json!({"revision": created["project"]["revision"], "clip_id": clip, "operations": [
        {"operation": "upsert", "time_seconds": 0, "pose": {"node_id": node, "translation": [0,0,0]}},
        {"operation": "upsert", "time_seconds": 1, "pose": {"node_id": node, "translation": [1,0,0]}}
    ]}));
    let keys = client.tool("list_keys", json!({"clip_id": clip}));
    let invalid = client.call(
        "edit_keys",
        json!({"revision": edited["revision"], "clip_id": clip, "operations": [
            {"operation":"move","node_id":node,"time_seconds":1,"to_seconds":0.75},
            {"operation":"delete","node_id":999,"time_seconds":0}
        ]}),
    );
    assert_eq!(invalid["isError"], true);
    assert_eq!(client.tool("list_keys", json!({"clip_id": clip})), keys);
    let moved = client.tool(
        "edit_keys",
        json!({"revision": edited["revision"], "clip_id": clip, "operations": [
            {"operation":"move","node_id":node,"time_seconds":1,"to_seconds":0.75}
        ]}),
    );
    let undo = client.tool(
        "edit_history",
        json!({"revision": moved["revision"],"action":"undo"}),
    );
    assert_eq!(
        client.tool("list_keys", json!({"clip_id": clip}))["keys"],
        keys["keys"]
    );
    let redo = client.tool(
        "edit_history",
        json!({"revision": undo["revision"],"action":"redo"}),
    );
    client.tool("set_view", json!({"clip_id":clip,"time_seconds":0.375}));
    let pose = client.tool("get_pose", json!({"node_ids":[node]}));
    assert!(
        distance(
            &pose["joints"][0]["local"]["translation"],
            &json!([0.5, 0, 0])
        ) < 1e-5
    );
    let path = dir.path().join("keys.animproj");
    client.tool(
        "save_project",
        json!({"revision":redo["revision"],"path":path}),
    );
    drop(client);
    std::fs::remove_file(source).unwrap();
    emulate_project_before_appendages(&path);
    let mut client = Client::start();
    client.initialize();
    let reopened = client.tool("open_project", json!({"revision":0,"path":path}));
    assert_eq!(
        client.tool("get_pose", json!({"node_ids":[node]}))["joints"],
        pose["joints"]
    );
    let deleted = client.tool(
        "edit_keys",
        json!({"revision":reopened["revision"],"clip_id":clip,"operations":[
            {"operation":"delete","node_id":node,"time_seconds":0.75}
        ]}),
    );
    client.tool(
        "save_project",
        json!({"revision":deleted["revision"],"path":path}),
    );
    client.tool(
        "open_project",
        json!({"revision":deleted["revision"],"path":path}),
    );
    assert_eq!(
        client.tool("list_keys", json!({"clip_id":clip}))["keys"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn moves_blender_wrist_with_its_original_segment_lengths() {
    let mut client = Client::start();
    client.initialize();
    let project = client.tool("import_glb", json!({"path":demo()}));
    client.tool("set_view", json!({"clip_id":null,"time_seconds":0}));
    let wrist = client.joint("Hand.L");
    let ids = [client.joint("UpperArm.L"), client.joint("Forearm.L"), wrist];
    let rest = client.tool("get_pose", json!({"node_ids":ids}));
    let root = &rest["joints"][0]["world_translation"];
    let elbow = &rest["joints"][1]["world_translation"];
    let tip = &rest["joints"][2]["world_translation"];
    let target: Vec<_> = root
        .as_array()
        .unwrap()
        .iter()
        .zip(tip.as_array().unwrap())
        .map(|(a, b)| a.as_f64().unwrap() * 0.25 + b.as_f64().unwrap() * 0.75)
        .collect();
    let chain = client.tool("add_ik_chain", json!({"revision":project["revision"],"tip_id":wrist,"min_bend_degrees":0,"max_bend_degrees":145}));
    client.tool(
        "edit_ik_chain",
        json!({"revision":chain["project"]["revision"],"chain_id":chain["created_chain_id"],
        "edit":{"action":"set_goal","target":target}}),
    );
    let pose = client.tool("get_pose", json!({"node_ids":ids}));
    assert_eq!(pose["ik"][0]["status"], "reached", "{pose}");
    assert!(
        distance(&pose["joints"][2]["world_translation"], &json!(target)) < 1e-4,
        "{pose}"
    );
    let actual_elbow = &pose["joints"][1]["world_translation"];
    assert!((distance(root, actual_elbow) - distance(root, elbow)).abs() < 1e-4);
    assert!(
        (distance(actual_elbow, &pose["joints"][2]["world_translation"]) - distance(elbow, tip))
            .abs()
            < 1e-4
    );
}

#[test]
fn foot_reaches_interpolated_target_respects_bend_limits_and_reopens() {
    let mut client = Client::start();
    client.initialize();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("leg.glb");
    let skeleton = json!({"asset":{"version":"2.0"}, "scene":0,"scenes":[{"nodes":[0]}],
        "nodes":[{"name":"Hip","children":[1]},{"name":"Knee","translation":[0,-1,0],"children":[2]},{"name":"Foot","translation":[0,-1,0]}],
        "skins":[{"joints":[0,1,2]}]});
    let mut data = serde_json::to_vec(&skeleton).unwrap();
    data.resize(data.len().next_multiple_of(4), b' ');
    let mut glb = Vec::from(*b"glTF");
    glb.extend_from_slice(&2_u32.to_le_bytes());
    glb.extend_from_slice(&(20 + data.len() as u32).to_le_bytes());
    glb.extend_from_slice(&(data.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"JSON");
    glb.extend(data);
    std::fs::write(&source, glb).unwrap();
    let opened = client.tool("import_glb", json!({"path":source}));
    let chain = client.tool("add_ik_chain", json!({"revision":opened["revision"],"tip_id":2,"axis":[0,0,1],"min_bend_degrees":10,"max_bend_degrees":90}));
    let id = &chain["created_chain_id"];
    let base = client.tool(
        "edit_ik_chain",
        json!({"revision":chain["project"]["revision"],"chain_id":id,
        "edit":{"action":"set_goal","target":[0,-0.1,0],"pole":[1,0,0]}}),
    );
    let limited = client.tool("get_pose", json!({"node_ids":[0,1,2]}));
    assert_eq!(limited["ik"][0]["detail"], "max_bend_limit", "{limited}");
    assert!((limited["ik"][0]["bend_degrees"].as_f64().unwrap() - 90.0).abs() < 1e-4);
    assert!(
        limited["joints"][1]["world_translation"][0]
            .as_f64()
            .unwrap()
            > 0.5
    );
    let created = client.tool(
        "create_clip",
        json!({"revision":base["revision"],"name":"Foot","duration_seconds":1}),
    );
    let clip = &created["created_clip_id"];
    let mut revision = created["project"]["revision"].clone();
    for (time, x) in [(0, 0.0), (1, 0.4)] {
        let next = client.tool("edit_ik_chain", json!({"revision":revision,"chain_id":id,
            "edit":{"action":"set_goal","clip_id":clip,"time_seconds":time,"target":[x,-1.6,0],"pole":[-1,0,0]}}));
        revision = next["revision"].clone();
    }
    client.tool("set_view", json!({"clip_id":clip,"time_seconds":0.5}));
    let pose = client.tool("get_pose", json!({"node_ids":[0,1,2]}));
    assert!(
        distance(
            &pose["joints"][2]["world_translation"],
            &json!([0.2, -1.6, 0])
        ) < 1e-4,
        "{pose}"
    );
    assert!(pose["joints"][1]["world_translation"][0].as_f64().unwrap() < 0.0);
    let path = dir.path().join("foot.animproj");
    client.tool("save_project", json!({"revision":revision,"path":path}));
    let reopened = client.tool("open_project", json!({"revision":revision,"path":path}));
    let persisted = client.tool("get_pose", json!({"node_ids":[0,1,2]}));
    assert_eq!(persisted["joints"], pose["joints"]);
    assert_eq!(persisted["ik"], pose["ik"]);
    client.tool(
        "edit_ik_chain",
        json!({"revision":reopened["revision"],"chain_id":id,
        "edit":{"action":"set_goal","target":[0,-2.5,0]}}),
    );
    client.tool("set_view", json!({"clip_id":null,"time_seconds":0}));
    let extended = client.tool("get_pose", json!({}));
    assert_eq!(extended["ik"][0]["detail"], "out_of_reach");
    assert!((extended["ik"][0]["bend_degrees"].as_f64().unwrap() - 10.0).abs() < 1e-4);
}

fn emulate_project_before_appendages(path: &std::path::Path) {
    let bytes = std::fs::read(path).unwrap();
    let size = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
    let mut snapshot: Value = serde_json::from_slice(&bytes[16..16 + size]).unwrap();
    snapshot["content"]
        .as_object_mut()
        .unwrap()
        .remove("appendages");
    let json = serde_json::to_vec(&snapshot).unwrap();
    let mut legacy = bytes[..8].to_vec();
    legacy.extend_from_slice(&(json.len() as u64).to_le_bytes());
    legacy.extend(json);
    legacy.extend_from_slice(&bytes[16 + size..]);
    std::fs::write(path, legacy).unwrap();
}

fn creature_demo() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/creature-rig.glb")
}

fn controller_status(pose: &Value, id: u64) -> &Value {
    pose["appendages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|result| result["controller_id"] == id)
        .unwrap()
}

fn rotation_delta(before: &Value, after: &Value) -> f64 {
    let dot: f64 = before
        .as_array()
        .unwrap()
        .iter()
        .zip(after.as_array().unwrap())
        .map(|(a, b)| a.as_f64().unwrap() * b.as_f64().unwrap())
        .sum();
    2.0 * dot.abs().clamp(0.0, 1.0).acos().to_degrees()
}

#[test]
fn creature_controls_key_interpolate_and_survive_reopening() {
    let mut client = Client::start();
    client.initialize();
    let dir = tempfile::tempdir().unwrap();
    let glb = dir.path().join("creature.glb");
    std::fs::copy(creature_demo(), &glb).unwrap();
    let imported = client.tool("import_glb", json!({"path":glb}));
    let t_root = client.joint("Tentacle.Base");
    let t_tip = client.joint("Tentacle.Tip");
    let t_middle = client.joint("Tentacle.02");
    let tail_root = client.joint("Tail.Base");
    let tail_tip = client.joint("Tail.Tip");
    let left = client.joint("Claw.Left");
    let right = client.joint("Claw.Right");
    let ids = [t_root, t_middle, t_tip, tail_root, tail_tip, left, right];
    let rest = client.tool("get_pose", json!({"node_ids":ids}));
    let created = client.tool(
        "create_clip",
        json!({"revision":imported["revision"], "name":"Creature motion", "duration_seconds":1}),
    );
    let clip = created["created_clip_id"].clone();
    let mut revision = created["project"]["revision"].clone();
    let presets = [
        (
            "Reach",
            json!({"kind":"tentacle","root_id":t_root,"tip_id":t_tip,"max_joint_bend_degrees":105}),
        ),
        (
            "Tail",
            json!({"kind":"tail","root_id":tail_root,"tip_id":tail_tip,"axis":[0,0,1],"max_bend_degrees":120}),
        ),
        (
            "Pincers",
            json!({"kind":"claw","left_id":left,"right_id":right,
            "left":{"axis":[0,0,1],"closed_degrees":0,"open_degrees":60},
            "right":{"axis":[0,0,-1],"closed_degrees":0,"open_degrees":40}}),
        ),
    ];
    let mut controls = Vec::new();
    for (name, preset) in presets {
        let created = client.tool(
            "create_appendage",
            json!({"revision":revision,"name":name,"preset":preset}),
        );
        controls.push(created["created_controller_id"].as_u64().unwrap());
        revision = created["project"]["revision"].clone();
    }
    let [tentacle, tail, claw] = controls.try_into().unwrap();
    let conflict = client.call("create_appendage", json!({"revision":revision,"name":"Overlap",
        "preset":{"kind":"tail","root_id":t_root,"tip_id":t_tip,"axis":[0,0,1],"max_bend_degrees":90}}));
    assert_eq!(conflict["isError"], true);
    for (controller, first, last) in [
        (
            tentacle,
            json!({"kind":"tentacle","target":[1.2,0.8,0.08],"guide":[0.82,0.95,0.09]}),
            json!({"kind":"tentacle","target":[1.05,1.04,0.24],"guide":[0.75,1.03,0.18]}),
        ),
        (
            tail,
            json!({"kind":"tail","bend_degrees":0}),
            json!({"kind":"tail","bend_degrees":80}),
        ),
        (
            claw,
            json!({"kind":"claw","opening":0}),
            json!({"kind":"claw","opening":1}),
        ),
    ] {
        for (time, values) in [(0, first), (1, last)] {
            let changed = client.tool("edit_appendage", json!({"revision":revision,"controller_id":controller,
                "edit":{"operation":"upsert_key","clip_id":clip,"time_seconds":time,"values":values}}));
            revision = changed["revision"].clone();
        }
    }
    let bad = client.call(
        "edit_appendage",
        json!({"revision":revision,"controller_id":claw,
        "edit":{"operation":"set","values":{"kind":"claw","opening":2}}}),
    );
    assert_eq!(bad["isError"], true);
    let before_batch = client.tool("list_appendages", json!({}));
    let invalid_batch = client.call("edit_appendages", json!({"revision":revision,"operations":[
        {"controller_id":tail,"edit":{"operation":"set","values":{"kind":"tail","bend_degrees":25}}},
        {"controller_id":claw,"edit":{"operation":"set","values":{"kind":"claw","opening":2}}}
    ]}));
    assert_eq!(invalid_batch["isError"], true);
    assert_eq!(client.tool("list_appendages", json!({})), before_batch);
    let applied_batch = client.tool("edit_appendages", json!({"revision":revision,"operations":[
        {"controller_id":tail,"edit":{"operation":"set","values":{"kind":"tail","bend_degrees":25}}},
        {"controller_id":claw,"edit":{"operation":"set","values":{"kind":"claw","opening":0.5}}}
    ]}));
    let batch_values = client.tool("list_appendages", json!({}));
    assert_eq!(
        batch_values["controllers"][1]["controller"]["values"]["bend_degrees"],
        json!(25.0)
    );
    assert_eq!(
        batch_values["controllers"][2]["controller"]["values"]["opening"],
        0.5
    );
    let undone_batch = client.tool(
        "edit_history",
        json!({"revision":applied_batch["revision"],"action":"undo"}),
    );
    revision = undone_batch["revision"].clone();
    assert_eq!(
        client.tool("list_appendages", json!({}))["controllers"],
        before_batch["controllers"]
    );
    let moved = client.tool(
        "edit_appendage",
        json!({"revision":revision,"controller_id":tail,
        "edit":{"operation":"move_key","clip_id":clip,"time_seconds":1,"to_seconds":0.75}}),
    );
    let deleted = client.tool(
        "edit_appendage",
        json!({"revision":moved["revision"],"controller_id":claw,
        "edit":{"operation":"delete_key","clip_id":clip,"time_seconds":1}}),
    );
    let undone = client.tool(
        "edit_history",
        json!({"revision":deleted["revision"],"action":"undo"}),
    );
    client.tool("set_view", json!({"clip_id":clip,"time_seconds":0.375}));
    let pose = client.tool("get_pose", json!({"node_ids":ids}));
    let solved = controller_status(&pose, tentacle);
    assert_eq!(solved["status"], "reached", "{solved}");
    assert!(distance(&solved["achieved_position"], &json!([1.14375, 0.89, 0.14])) < 0.001);
    assert_eq!(
        controller_status(&pose, tail)["values"]["bend_degrees"],
        40.0
    );
    assert!(
        distance(
            &pose["joints"][4]["world_translation"],
            &rest["joints"][4]["world_translation"]
        ) > 0.15
    );
    assert_eq!(controller_status(&pose, claw)["values"]["opening"], 0.375);
    for (index, angle) in [(5, 22.5), (6, 15.0)] {
        assert!(
            (rotation_delta(
                &rest["joints"][index]["local"]["rotation"],
                &pose["joints"][index]["local"]["rotation"]
            ) - angle)
                .abs()
                < 0.002,
            "Wrong rotation at branch {index}"
        );
    }
    let listed = client.tool("list_appendages", json!({"controller_id":tail}));
    assert_eq!(
        listed["controllers"][0]["controller"]["keys"][clip.as_u64().unwrap().to_string()][1]["time_seconds"],
        0.75
    );

    let project_path = dir.path().join("creature.animproj");
    client.tool(
        "save_project",
        json!({"revision":undone["revision"],"path":project_path}),
    );
    drop(client);
    std::fs::remove_file(glb).unwrap();
    let mut reopened = Client::start();
    reopened.initialize();
    let project = reopened.tool("open_project", json!({"revision":0,"path":project_path}));
    assert_eq!(project["appendage_count"], 3);
    let actual = reopened.tool("get_pose", json!({"node_ids":ids}));
    assert_eq!(actual["time_seconds"], 0.375);
    assert_eq!(actual["joints"], pose["joints"]);
    assert_eq!(actual["appendages"], pose["appendages"]);
}

#[test]
fn guide_bends_a_straight_tentacle_and_out_of_reach_keeps_link_lengths() {
    let mut client = Client::start();
    client.initialize();
    let imported = client.tool("import_glb", json!({"path":creature_demo()}));
    let names = [
        "Tentacle.Base",
        "Tentacle.01",
        "Tentacle.02",
        "Tentacle.03",
        "Tentacle.Tip",
    ];
    let nodes = names.map(|name| client.joint(name));
    let rest = client.tool("get_pose", json!({"node_ids":nodes}));
    let created = client.tool("create_appendage", json!({"revision":imported["revision"],"name":"Straight chain",
        "preset":{"kind":"tentacle","root_id":nodes[0],"tip_id":nodes[4],"max_joint_bend_degrees":100}}));
    let id = created["created_controller_id"].as_u64().unwrap();
    let mut revision = created["project"]["revision"].clone();
    let mut middle = Vec::new();
    for guide_y in [1.10, 0.30] {
        let edit = client.tool("edit_appendage", json!({"revision":revision,"controller_id":id,
            "edit":{"operation":"set","values":{"kind":"tentacle","target":[1.20,0.70,0],"guide":[0.85,guide_y,0]}}}));
        revision = edit["revision"].clone();
        let pose = client.tool("get_pose", json!({"node_ids":nodes}));
        let result = controller_status(&pose, id);
        assert_eq!(result["status"], "reached", "{result}");
        middle.push(pose["joints"][2]["world_translation"][1].as_f64().unwrap());
    }
    assert!(middle[0] > 0.73 && middle[1] < 0.67, "{middle:?}");
    client.tool("edit_appendage", json!({"revision":revision,"controller_id":id,
        "edit":{"operation":"set","values":{"kind":"tentacle","target":[4,0.70,0],"guide":[0.85,1,0]}}}));
    let pose = client.tool("get_pose", json!({"node_ids":nodes}));
    assert_eq!(controller_status(&pose, id)["status"], "limited");
    for index in 0..nodes.len() - 1 {
        let length = |pose: &Value| {
            distance(
                &pose["joints"][index]["world_translation"],
                &pose["joints"][index + 1]["world_translation"],
            )
        };
        assert!((length(&pose) - length(&rest)).abs() < 0.0001);
    }
}

fn tracer_config(
    name: &str,
    node_id: u64,
    clip_id: &Value,
    space: Value,
    range: [f32; 2],
) -> Value {
    json!({"name":name,"node_id":node_id,"clip_id":clip_id,"space":space,"local_offset":[0,0,0],
        "start_seconds":range[0],"end_seconds":range[1],"frames_per_second":4,"samples_per_frame":2})
}

fn near(actual: &Value, expected: f64, tolerance: f64) {
    let value = actual.as_f64().unwrap();
    assert!(
        (value - expected).abs() < tolerance,
        "{value} differs from {expected} by more than {tolerance}"
    );
}

#[test]
fn tracer_measures_world_and_root_relative_motion_and_pages_by_revision() {
    let mut client = Client::start();
    client.initialize();
    let loaded = client.tool("import_glb", json!({"path":demo()}));
    let joint = client.joint("Root");
    let hand = client.joint("Hand.L");
    let clip = client.tool(
        "create_clip",
        json!({"revision":loaded["revision"],"name":"Tracer math","duration_seconds":1}),
    );
    let id = &clip["created_clip_id"];
    let keys = client.tool("edit_keys", json!({"revision":clip["project"]["revision"],"clip_id":id,"operations":[
        {"operation":"upsert","time_seconds":0,"pose":{"node_id":joint,"translation":[0,0,0],"rotation":[0,0,0,1]}},
        {"operation":"upsert","time_seconds":1,"pose":{"node_id":joint,"translation":[2,0,0],"rotation":[0,
            std::f64::consts::FRAC_1_SQRT_2,0,std::f64::consts::FRAC_1_SQRT_2]}}
    ]}));
    let world = tracer_config(
        "World motion",
        joint,
        id,
        json!({"kind":"world"}),
        [0.0, 0.95],
    );
    let tracked = client.tool(
        "create_tracer",
        json!({"revision":keys["revision"],"settings":world}),
    );
    let trace = &tracked["created_tracer_id"];
    let page = client.tool("get_trace_samples", json!({"tracer_id":trace,"limit":3}));
    assert_eq!(page["total_samples"], 9);
    assert_eq!(page["next_offset"], 3);
    near(&page["sample_rate_hz"], 8.0, 1e-6);
    near(&page["samples"][1]["time_seconds"], 0.125, 1e-6);
    near(&page["samples"][1]["frame"], 0.5, 1e-6);
    let rest = client.tool(
        "get_trace_samples",
        json!({"tracer_id":trace,"revision":page["revision"],"offset":page["next_offset"]}),
    );
    assert!(rest["next_offset"].is_null());
    near(&rest["samples"][5]["time_seconds"], 0.95, 1e-6);
    for row in page["samples"]
        .as_array()
        .unwrap()
        .iter()
        .chain(rest["samples"].as_array().unwrap())
    {
        near(&row["linear_meters_per_second"], 2.0, 1e-4);
        near(&row["angular_degrees_per_second"], 90.0, 0.003);
    }
    near(&rest["peaks"]["angular"]["speed"], 90.0, 0.003);
    let mut local = tracer_config(
        "Moving root",
        hand,
        id,
        json!({"kind":"root","node_id":joint}),
        [0.0, 1.0],
    );
    local["local_offset"] = json!([0.05, 0.04, 0]);
    let relative = client.tool(
        "create_tracer",
        json!({"revision":tracked["project"]["revision"],"settings":local}),
    );
    let relative_id = &relative["created_tracer_id"];
    let result = client.tool("get_trace_samples", json!({"tracer_id":relative_id}));
    let first = &result["samples"][0]["position"];
    for row in result["samples"].as_array().unwrap() {
        assert!(distance(&row["position"], first) < 0.00001, "{row}");
        near(&row["linear_meters_per_second"], 0.0, 0.00002);
        near(&row["angular_degrees_per_second"], 0.0, 0.0001);
    }
    let invalid_root = client.call("edit_tracer",json!({"revision":relative["project"]["revision"],"tracer_id":relative_id,"edit":{
        "operation":"configure","settings":tracer_config("Invalid root",joint,id,json!({"kind":"root","node_id":hand}),[0.0,1.0])
    }}));
    assert_eq!(invalid_root["isError"], true);
    let changed = client.tool("edit_keys", json!({"revision":relative["project"]["revision"],"clip_id":id,"operations":[
        {"operation":"upsert","time_seconds":0.5,"pose":{"node_id":joint,"translation":[1,0,0]}},
        {"operation":"upsert","time_seconds":1,"pose":{"node_id":joint,"translation":[0,0,0]}}
    ]}));
    assert_eq!(
        client.call(
            "get_trace_samples",
            json!({"tracer_id":trace,"revision":page["revision"]})
        )["isError"],
        true
    );
    let current = client.tool(
        "get_trace_samples",
        json!({"tracer_id":trace,"revision":changed["revision"]}),
    );
    near(
        &current["samples"][4]["linear_meters_per_second"],
        2.0,
        0.0001,
    );
    assert!(
        distance(
            &current["samples"][6]["position"],
            &rest["samples"][3]["position"]
        ) > 0.3
    );
    let single = client.tool("edit_tracer",json!({"revision":changed["revision"],"tracer_id":relative_id,
        "edit":{"operation":"configure","settings":tracer_config("One frame",hand,id,json!({"kind":"world"}),[0.375,0.375])}}));
    let row = client.tool(
        "get_trace_samples",
        json!({"tracer_id":relative_id,"revision":single["revision"]}),
    );
    assert_eq!(row["total_samples"], 1);
    assert!(row["samples"][0]["linear_meters_per_second"].is_null());
    assert!(row["samples"][0]["angular_degrees_per_second"].is_null());
}

fn transform_offset(matrix: &Value, offset: [f64; 3]) -> Value {
    let mut point = [0.0; 3];
    for (axis, component) in point.iter_mut().enumerate() {
        *component = matrix[3][axis].as_f64().unwrap();
        for (column, value) in offset.into_iter().enumerate() {
            *component += value * matrix[column][axis].as_f64().unwrap();
        }
    }
    json!(point)
}

#[test]
fn tracer_uses_solved_pose_and_survives_project_reopening() {
    let mut client = Client::start();
    client.initialize();
    let folder = tempfile::tempdir().unwrap();
    let sample_project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/creature-controls.animproj");
    let opened = client.tool("open_project", json!({"revision":0,"path":sample_project}));
    assert_eq!(opened["tracer_count"], 0);
    let tip = client.joint("Tentacle.Tip");
    let clip = &opened["clip_id"];
    let mut settings = tracer_config(
        "Reach trace",
        tip,
        clip,
        json!({"kind":"world"}),
        [0.25, 1.25],
    );
    settings["frames_per_second"] = json!(20);
    settings["samples_per_frame"] = json!(1);
    let offset = [0.07, 0.01, 0.0];
    settings["local_offset"] = json!(offset);
    let added = client.tool(
        "create_tracer",
        json!({"revision":opened["revision"],"settings":settings}),
    );
    let id = &added["created_tracer_id"];
    let trace = client.tool("get_trace_samples", json!({"tracer_id":id}));
    let sample = &trace["samples"][5];
    near(&sample["time_seconds"], 0.5, 1e-7);
    client.tool(
        "set_view",
        json!({"clip_id":clip,"time_seconds":sample["time_seconds"]}),
    );
    let pose = client.tool("get_pose", json!({"node_ids":[tip]}));
    near(&pose["time_seconds"], 0.5, 1e-7);
    let computed = transform_offset(&pose["joints"][0]["world_matrix_columns"], offset);
    assert!(distance(&computed, &sample["position"]) < 0.0001);
    let controllers = client.tool("list_appendages", json!({}));
    let tentacle = controllers["controllers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["controller"]["preset"]["kind"] == "tentacle")
        .unwrap();
    let goal = tentacle["current_values"].clone();
    let changed = client.tool(
        "edit_appendage",
        json!({"revision":controllers["revision"],"controller_id":tentacle["controller"]["id"],
        "edit":{"operation":"upsert_key","clip_id":clip,"time_seconds":sample["time_seconds"],
            "values":{"kind":"tentacle","target":[1.01,1.04,0.12],"guide":goal["guide"]}}}),
    );
    let updated = client.tool(
        "get_trace_samples",
        json!({"tracer_id":id,"revision":changed["revision"]}),
    );
    assert!(distance(&updated["samples"][5]["position"], &sample["position"]) > 0.05);
    let new_pose = client.tool("get_pose", json!({"node_ids":[tip]}));
    assert!(
        distance(
            &transform_offset(&new_pose["joints"][0]["world_matrix_columns"], offset),
            &updated["samples"][5]["position"]
        ) < 0.0001
    );
    let path = folder.path().join("trace.animproj");
    let saved = client.tool(
        "save_project",
        json!({"revision":changed["revision"],"path":path}),
    );
    let reopened = client.tool(
        "open_project",
        json!({"revision":saved["revision"],"path":path}),
    );
    assert_eq!(reopened["tracer_count"], 1);
    let persisted = client.tool(
        "get_trace_samples",
        json!({"tracer_id":id,"revision":reopened["revision"]}),
    );
    assert_eq!(updated["samples"], persisted["samples"]);
    let removed = client.tool(
        "edit_tracer",
        json!({"revision":reopened["revision"],"tracer_id":id,"edit":{"operation":"remove"}}),
    );
    assert_eq!(removed["tracer_count"], 0);
    let restored = client.tool(
        "edit_history",
        json!({"revision":removed["revision"],"action":"undo"}),
    );
    assert_eq!(restored["tracer_count"], 1);
    assert_eq!(
        client.tool("get_trace_samples", json!({"tracer_id":id}))["samples"],
        persisted["samples"]
    );
}

fn export_request(profile: &str, clip_id: usize, output: &std::path::Path, name: &str) -> Value {
    json!({"profile":profile,"clip_ids":[clip_id],"frames_per_second":30,"output_directory":output,"bundle_name":name})
}

#[test]
fn native_export_bakes_creature_bones_and_reimports_exact_samples() {
    let mut client = Client::start();
    client.initialize();
    let folder = tempfile::tempdir().unwrap();
    let sample_project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/creature-controls.animproj");
    let opened = client.tool("open_project", json!({"revision":0,"path":sample_project}));
    let ids =
        ["Tentacle.Tip", "Tail.Tip", "Claw.Left", "Claw.Right"].map(|name| client.joint(name));
    let times = [0.0, 0.5, 0.9, 1.4, 2.0];
    let original: Vec<_> = times
        .iter()
        .map(|time| client.tool("get_pose", json!({"node_ids":ids,"time_seconds":time})))
        .collect();
    let draft = client.tool(
        "set_pose",
        json!({"revision":opened["revision"],"edits":[
            {"node_id":ids[2],"translation":[9,9,9]}
        ]}),
    );
    let mut request = export_request("blender", 0, folder.path(), "Creature");
    let clip = client.tool(
        "create_clip",
        json!({"revision":draft["revision"],"name":"Second take","duration_seconds":1.013}),
    );
    request["clip_ids"] = json!([0, clip["created_clip_id"]]);
    let args = json!({"revision":clip["project"]["revision"],"request":request});
    let plan = client.tool("plan_export", args.clone());
    assert_eq!(
        plan["files"],
        json!(["animation.glb", "export-report.json"])
    );
    assert_eq!(plan["clips"][0]["samples"], 61);
    assert_eq!(plan["clips"][1]["samples"], 32);
    assert!(!folder.path().join("Creature").exists());
    let report = client.tool("export_clips", args.clone());
    assert_eq!(report["bone_map"].as_array().unwrap().len(), 13);
    assert!(report["baked"][0]["animated_nodes"].as_u64().unwrap() >= 13);
    assert!(folder.path().join("Creature/export-report.json").is_file());
    assert_eq!(client.call("export_clips", args)["isError"], true);
    assert_eq!(
        client.tool("get_project", json!({}))["revision"],
        clip["project"]["revision"]
    );

    let exported = client.tool(
        "import_glb",
        json!({"path":folder.path().join("Creature/animation.glb")}),
    );
    assert_eq!(exported["rig"]["joint_count"], 13);
    assert_eq!(exported["rig"]["clips"][0]["name"], "Reach and grasp");
    assert_eq!(exported["rig"]["clips"][1]["name"], "Second take");
    near(
        &exported["rig"]["clips"][1]["duration_seconds"],
        1.013,
        0.000_001,
    );
    for (&time, pose) in times.iter().zip(&original) {
        let baked = client.tool("get_pose", json!({"node_ids":ids,"time_seconds":time}));
        assert!(baked["appendages"].as_array().unwrap().is_empty());
        for (a, b) in pose["joints"]
            .as_array()
            .unwrap()
            .iter()
            .zip(baked["joints"].as_array().unwrap())
        {
            assert!(
                distance(&a["world_translation"], &b["world_translation"]) < 0.000_1,
                "{time}: {a} vs {b}"
            );
            assert!(
                rotation_delta(&a["local"]["rotation"], &b["local"]["rotation"]) < 0.07,
                "{time}: {a} vs {b}"
            );
        }
    }
}

#[test]
fn export_preserves_baked_limb_ik_and_root_motion() {
    let mut client = Client::start();
    client.initialize();
    let folder = tempfile::tempdir().unwrap();
    let loaded = client.tool("import_glb", json!({"path":demo()}));
    let [root, wrist] = ["Root", "Hand.L"].map(|name| client.joint(name));
    let rest = client.tool("get_pose", json!({"node_ids":[root],"time_seconds":0}));
    let mut translated = rest["joints"][0]["local"]["translation"].clone();
    translated[0] = json!(translated[0].as_f64().unwrap() + 0.16);
    let keyed = client.tool("edit_keys", json!({"revision":loaded["revision"],"clip_id":0,"operations":[
        {"operation":"upsert","time_seconds":0,"pose":{"node_id":root,"translation":rest["joints"][0]["local"]["translation"]}},
        {"operation":"upsert","time_seconds":1,"pose":{"node_id":root,"translation":translated}}
    ]}));
    let limb = client.tool(
        "add_ik_chain",
        json!({"revision":keyed["revision"],"tip_id":wrist,
        "min_bend_degrees":10,"max_bend_degrees":120}),
    );
    let changed = client.tool(
        "edit_ik_chain",
        json!({"revision":limb["project"]["revision"],"chain_id":limb["created_chain_id"],"edit":{
        "action":"set_goal","target":[0.8,0.89,0.18],"pole":[0.6,0.66,0.45]}}),
    );
    let expected = client.tool(
        "get_pose",
        json!({"node_ids":[root,wrist],"time_seconds":0.5}),
    );
    assert!(!expected["ik"].as_array().unwrap().is_empty());
    let unreal_plan = client.tool(
        "plan_export",
        json!({"revision":changed["revision"],"request":export_request("unreal_engine",0,folder.path(),"LimbUE")}),
    );
    assert!(
        unreal_plan["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file == "apply_ik_precision.py")
    );
    client.tool("export_clips",json!({"revision":changed["revision"],"request":export_request("blender",0,folder.path(),"Limb")}));
    client.tool(
        "import_glb",
        json!({"path":folder.path().join("Limb/animation.glb")}),
    );
    let result = client.tool(
        "get_pose",
        json!({"node_ids":[root,wrist],"time_seconds":0.5}),
    );
    assert!(result["ik"].as_array().unwrap().is_empty());
    for index in 0..2 {
        assert!(
            distance(
                &result["joints"][index]["world_translation"],
                &expected["joints"][index]["world_translation"]
            ) < 0.000_01
        );
    }
}

#[test]
fn fbx_profiles_write_bundles_with_real_blender_when_configured() {
    let Some(blender) = std::env::var_os("ANIMATIONAPP_TEST_BLENDER") else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let mut client = Client::start();
    client.initialize();
    let profiles = client.tool("list_export_profiles", json!({}));
    assert_eq!(profiles["profiles"].as_array().unwrap().len(), 3);
    let sample_project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/creature-controls.animproj");
    let opened = client.tool("open_project", json!({"revision":0,"path":sample_project}));
    for (profile, forward, up, units) in [
        ("roblox_studio", "Z", "Y", "studs (1 stud = 0.28 m)"),
        (
            "unreal_engine",
            "-Y",
            "Z",
            "centimetres (1 source metre = 100 cm)",
        ),
    ] {
        let mut request = export_request(profile, 0, folder.path(), profile);
        request["blender_path"] = json!(std::path::PathBuf::from(&blender));
        let args = json!({"revision":opened["revision"],"request":request});
        let preview = client.tool("plan_export", args.clone());
        assert!(preview["issues"].as_array().unwrap().is_empty());
        assert_eq!(preview["forward_axis"], forward);
        assert_eq!(preview["up_axis"], up);
        assert_eq!(preview["units"], units);
        assert_eq!(preview["files"].as_array().unwrap().len(), 3);
        let exported = client.tool("export_clips", args);
        assert_eq!(
            exported["fbx_backend"]["fbx_versions"]
                .as_object()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(exported["clips"][0]["samples"], 61);
        if profile == "unreal_engine" {
            let mesh_fbx = std::fs::read(folder.path().join(profile).join("rig.fbx")).unwrap();
            let smoothing_layer = b"LayerElementSmoothing";
            assert!(
                mesh_fbx
                    .windows(smoothing_layer.len())
                    .any(|name| name == smoothing_layer),
                "Unreal FBX must include a mesh smoothing layer"
            );
        }
        for file in preview["files"].as_array().unwrap() {
            let file = file.as_str().unwrap();
            let file = folder.path().join(profile).join(file);
            assert!(file.is_file(), "{file:?}");
        }
    }
}

#[test]
fn contact_mcp_config_scan_preview_and_seek() {
    let mut client = Client::start();
    client.initialize();
    let file =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/R15-Collision.animproj");
    let opened = client.tool("open_project", json!({"path":file,"revision":0}));
    let hand = client.joint("LeftHand");
    let arm = client.joint("LeftLowerArm");
    let shoulder = client.joint("LeftUpperArm");
    let target = client.joint("UpperTorso");
    let leg = client.joint("RightUpperLeg");
    let revision = opened["revision"].as_u64().unwrap();
    let invalid = client.call(
        "set_collisions",
        json!({"revision":revision,"settings":[
        {"part":hand,"targets":[target],"enabled":true,"percent":0},
        {"part":arm,"targets":[leg],"enabled":true,"percent":101}]}),
    );
    assert_eq!(invalid["isError"], true);
    let configured = client.tool(
        "set_collisions",
        json!({"revision":revision,"settings":[
        {"part":hand,"targets":[target],"enabled":true,"percent":20},
        {"part":arm,"targets":[leg],"enabled":true,"percent":10},
        {"part":shoulder,"targets":[leg],"enabled":true,"percent":0}]}),
    );
    let revision = configured["revision"].as_u64().unwrap();
    let info = client.tool("get_collisions", json!({}));
    assert_eq!(
        info["bodies"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["setting"]["enabled"] == true)
            .count(),
        3
    );
    let scan = client.tool(
        "check_collisions",
        json!({"revision":revision,"fps":30,"clip_id":0,"preview_smooth":true}),
    );
    assert_eq!(scan["exceeded"], 1);
    let current = client.tool("check_collisions", json!({"revision":revision,"clip_id":0}));
    assert_eq!(current["intervals"], scan["intervals"]);
    let event = current["intervals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["exceeded"] == true)
        .unwrap();
    assert_eq!(event["part"], hand);
    assert!(event["frame"].as_f64().unwrap() > 0. && event["frame"].as_f64().unwrap() < 1.);
    let result = client.tool(
        "seek_collision",
        json!({"revision":revision,"clip_id":0,"index":event["index"]}),
    );
    let now = client.tool("get_project", json!({}));
    assert_eq!(now["time_seconds"], result["interval"]["time_seconds"]);
    assert_eq!(
        client.tool("get_collisions", json!({}))["selected_interval"]["part"],
        hand
    );
    let moved=client.tool("transform_group",json!({"revision":revision,"group":{"parts":[arm,hand],"shift_studs":[0.0,0.0,0.1],"degrees":[0.0,5.0,0.0]}}));
    assert!(moved["accepted_fraction"].is_number());
}

impl Client {
    fn studio(&mut self, name: &str, mut args: Value) -> Value {
        args["revision"] = self.tool("get_project", json!({}))["revision"].clone();
        self.tool(name, args)
    }
}
#[test]
fn studio_r15_shoot_retake_props_preview_and_reload() {
    let mut c = Client::start();
    c.initialize();
    let schemas = c.request("tools/list", json!({}));
    let names = schemas["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(names.len(), 95);
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("ANIMATIONAPP_STUDIO_PROOF")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| tmp.path().to_owned());
    let p = c.studio("create_avatar", json!({"rig":"R15","duration_seconds":1}));
    assert_eq!(p["ik_chain_count"], 4);
    let mid = c.joint("LeftLowerArm");
    let hand = c.joint("LeftHand");
    let rules=c.studio("set_joint_rule",json!({"node_id":mid,"turn_axis":"Y","steps":1,"enabled":true,"hinge":"X","bounds_deg":[[0,125],[-180,180],[-180,180]]}));
    let id = rules["joint"]["chain_id"].as_u64().unwrap();
    let before = c.studio("get_joint_rules", json!({"node_id":mid}));
    near(
        &before["joints"][0]["directions"][0][2],
        -std::f64::consts::FRAC_1_SQRT_2,
        1e-5,
    );
    assert_eq!(
        c.call(
            "set_joint_rule",
            json!({"revision":1,"node_id":mid,"enabled":false})
        )["isError"],
        true
    );
    c.studio(
        "set_root_limits",
        json!({"chain_id":id,"bounds_deg":[[-140,140],[-180,180],[-180,180]]}),
    );
    c.studio("set_root_limits", json!({"chain_id":id,"bounds_deg":null}));
    let asset=c.studio("add_prop",json!({"source":"sword","mount":{"node_id":hand},"offset_m":[0.,-0.065,0.],"degrees":[-90.,0.,0.],"scale":0.78}));
    assert_eq!(asset["prop_count"], 1);
    let page = c.studio("get_surface", json!({"surface":0,"count":1}));
    assert_eq!(
        page["triangles"][0]["vertices_m"].as_array().unwrap().len(),
        3
    );
    c.studio(
        "edit_prop",
        json!({"prop_id":0,"mount":{"surface":0,"triangle":0,"weights":[0.2,0.5,0.3]}}),
    );
    assert_eq!(
        c.studio("list_props", json!({}))["props"][0]["mount"]["triangle"],
        0
    );
    c.studio("edit_prop", json!({"prop_id":0,"mount":{"node_id":hand}}));
    c.studio(
        "add_prop",
        json!({"source":"glb","path":demo(),"mount":{"node_id":hand}}),
    );
    c.studio("remove_prop", json!({"prop_id":1}));
    let initial = c.studio("list_props", json!({}));
    for (index, (y, z)) in [
        (0.93, -0.20),
        (1.07, -0.22),
        (0.74, 0.),
        (1.335, 0.),
        (0.93, -0.20),
        (0.82, -0.14),
    ]
    .into_iter()
    .enumerate()
    {
        if index == 5 {
            c.tool("set_view", json!({"clip_id":0,"time_seconds":0.1}));
        }
        let result = c.studio(
            "shoot_frame",
            json!({"fps":10,"goals":[{"chain_id":id,"target":[-0.48,y,z]}]}),
        );
        let solution = result["ik"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["chain_id"] == id)
            .unwrap();
        near(
            &solution["bend_degrees"],
            [80.25, 108.0, 0., 125., 80.25, 51.775][index],
            if index == 1 { 10. } else { 0.1 },
        );
    }
    let before = c.studio("get_timeline", json!({"fps":10}));
    assert_eq!(before["frames"].as_array().unwrap().len(), 5);
    let mut range =
        json!({"mode":"smooth","fps":10,"from_seconds":0.,"to_seconds":0.4,"node_ids":[mid,hand]});
    let preview = c.studio("preview_range", range.clone());
    assert_eq!(preview["applied"], false);
    assert_eq!(c.studio("get_timeline", json!({"fps":10})), before);
    c.studio("apply_range", range.clone());
    range["mode"] = json!("play");
    let after = c.studio("preview_range", range.clone());
    assert_eq!(preview["samples"], after["samples"]);
    range["loops"] = json!(2);
    range["keys_only"] = json!(true);
    assert_eq!(
        c.studio("preview_range", range)["samples"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    let moved = c.studio("list_props", json!({"time_seconds":0.3}));
    assert_ne!(
        initial["props"][0]["world_matrix_columns"],
        moved["props"][0]["world_matrix_columns"]
    );
    let png = dir.join("sword.png");
    let preview = c.studio(
        "render_preview",
        json!({"path":png,"time_seconds":0.15,"ghosts":true,"size":640,"mode":"smooth","trace_node":hand,"axis_node":mid,"to_seconds":0.4}),
    );
    assert_eq!(preview["ghost_times"].as_array().unwrap().len(), 2);
    assert_eq!(&std::fs::read(&png).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(
        c.call(
            "render_preview",
            json!({"revision":preview["revision"],"path":png})
        )["isError"],
        true
    );
    c.studio("render_preview",json!({"path":dir.join("side.png"),"time_seconds":0.3,"view":"side","size":512,"bones":false}));
    let path = dir.join("sword.animproj");
    c.studio("save_project", json!({"path":path}));
    c.studio("open_project", json!({"path":path}));
    assert_eq!(
        c.studio("list_props", json!({"time_seconds":0.3}))["props"],
        moved["props"]
    );
    assert_eq!(
        c.studio("get_joint_rules", json!({"node_id":mid}))["joints"],
        json!([rules["joint"]])
    );
    let bend = c.studio("set_ik_bend", json!({"chain_id":id,"degrees":60.}));
    let solved = bend["ik"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["chain_id"] == id)
        .unwrap();
    near(&solved["bend_degrees"], 60., 0.1);
    c.studio(
        "export_clips",
        json!({"request":export_request("blender",0,tmp.path(),"Saved")}),
    );
    assert!(tmp.path().join("Saved/animation.glb").is_file());
    if let Some(blender) = std::env::var_os("ANIMATIONAPP_TEST_BLENDER") {
        for profile in ["roblox_studio", "unreal_engine"] {
            let mut request = export_request(profile, 0, tmp.path(), profile);
            request["blender_path"] = json!(std::path::PathBuf::from(&blender));
            c.studio("export_clips", json!({"request":request}));
            assert!(tmp.path().join(profile).join("rig.fbx").is_file());
            assert!(
                tmp.path()
                    .join(profile)
                    .join("clip-000-Take-1.fbx")
                    .is_file()
            );
        }
    }
}
#[test]
fn studio_r6_clipboard_record_and_filter() {
    let mut c = Client::start();
    c.initialize();
    c.studio("create_avatar", json!({"rig":"R6"}));
    let arm = c.joint("Right Arm");
    let left = c.joint("Left Arm");
    c.studio("set_joint_rule",json!({"node_id":arm,"enabled":true,"hinge":"free","axes":[false,false,true],"bounds_deg":[[-180,180],[-180,180],[-60,60]]}));
    let gesture = json!([{"node_id":arm,"rotation":[0.,0.,0.5,0.8660254]}]);
    c.studio("set_pose", json!({"edits":gesture}));
    let first = c.studio("shoot_frame", json!({"fps":20}));
    near(&first["time_seconds"], 0.05, 1e-6);
    assert_eq!(first["has_pose_overrides"], false);
    c.studio("copy_pose", json!({}));
    c.studio("paste_pose", json!({"mirror":true}));
    let pose = c.tool("get_pose", json!({"node_ids":[left]}));
    near(&pose["joints"][0]["local"]["rotation"][2], -0.5, 1e-5);
    c.studio("mirror_pose", json!({}));
    c.studio("store_pose", json!({"edits":gesture}));
    let before = c.studio("get_timeline", json!({}));
    c.studio(
        "start_recording",
        json!({"from_seconds":0.2,"to_seconds":0.6,"fps":10}),
    );
    c.studio("record_sample", json!({"edits":gesture}));
    std::thread::sleep(Duration::from_millis(15));
    let live = c.studio("record_sample", json!({}));
    assert!(live["time_seconds"].as_f64().unwrap() > 0.2);
    assert_eq!(c.studio("get_recording", json!({}))["active"], true);
    c.studio("cancel_recording", json!({}));
    assert_eq!(before, c.studio("get_timeline", json!({})));
    c.studio(
        "start_recording",
        json!({"from_seconds":0.2,"to_seconds":0.6,"fps":10,"passes":1}),
    );
    for i in 0..=4 {
        let rot = if i % 2 == 0 {
            json!([0., 0., 0., 1.])
        } else {
            json!([0., 0., 0.5, 0.8660254])
        };
        let sample = c.studio(
            "record_sample",
            json!({"elapsed_seconds":i as f64/10.,"edits":[{"node_id":arm,"rotation":rot}]}),
        );
        assert_eq!(sample["complete"], i == 4);
    }
    let take = c.studio("stop_recording", json!({}));
    near(&take["recorded_seconds"][1], 0.6, 1e-5);
    let mut range =
        json!({"mode":"play","from_seconds":0.2,"to_seconds":0.6,"fps":10,"node_ids":[arm]});
    let raw = c.studio("preview_range", range.clone());
    let angle = raw["samples"][1]["joints"][0]["local"]["rotation"][2]
        .as_f64()
        .unwrap();
    assert!(angle > 0. && angle < 0.5);
    range["mode"] = json!("denoise");
    let filtered = c.studio("preview_range", range.clone());
    assert_ne!(raw["samples"], filtered["samples"]);
    c.studio("apply_range", range.clone());
    range["mode"] = json!("play");
    assert_eq!(
        c.studio("preview_range", range.clone())["samples"],
        filtered["samples"]
    );
    c.studio("edit_history", json!({"action":"undo"}));
    assert_eq!(
        c.studio("preview_range", range.clone())["samples"],
        raw["samples"]
    );
    for mode in ["hold", "original"] {
        range["mode"] = json!(mode);
        c.studio("apply_range", range.clone());
    }
}

#[test]
fn hitbox_custom_glb_limits_sweep_save_and_reset() {
    let mut c = Client::start();
    c.initialize();
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("ANIMATIONAPP_HITBOX_PROOF")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| tmp.path().to_owned());
    c.tool("import_glb", json!({"path":demo()}));
    let arm = c.joint("Forearm.L");
    let wrist = c.joint("Hand.L");
    let torso = c.joint("Spine");
    let head = c.joint("Head");
    let clip = c.studio(
        "create_clip",
        json!({"name":"Bone sweep","duration_seconds":1.}),
    )["created_clip_id"]
        .as_u64()
        .unwrap();
    let config = |kind: &str, diameter: f32, limit: f32| {
        json!({
            "settings":[{"part":arm,"targets":[torso],"enabled":true,"percent":limit}],
            "hitboxes":[{"part":arm,"child":wrist,"shape":kind,"thickness_studs":diameter},
            {"part":torso,"child":head,"shape":"box","thickness_studs":1.7,"depth_studs":1.3}]
        })
    };
    c.studio("set_collisions", config("ellipsoid", 0.8, 20.));
    let initial = c.tool("get_collisions", json!({}));
    let center = |i| {
        let row = initial["bodies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["node_id"] == i)
            .unwrap();
        glam::Vec3::from(serde_json::from_value::<[f32; 3]>(row["world_center_m"].clone()).unwrap())
    };
    assert!(initial["overlaps"].as_array().unwrap().is_empty());
    let shift = (center(torso) - center(arm)) * 2. / 0.28;
    let movement = json!({"group":{"parts":[arm],"shift_studs":shift,"degrees":[0.,0.,0.]}});
    let mut invalid = config("box", 0., 0.);
    invalid["revision"] = initial["revision"].clone();
    assert_eq!(c.call("set_collisions", invalid)["isError"], true);
    assert_eq!(c.tool("get_collisions", json!({})), initial);
    let mut fractions = vec![];
    for (shape, d, limit) in [
        ("ellipsoid", 0.8, 0.),
        ("ellipsoid", 0.8, 20.),
        ("ellipsoid", 0.8, 100.),
        ("ellipsoid", 0.2, 0.),
        ("box", 0.8, 0.),
    ] {
        c.studio("set_collisions", config(shape, d, limit));
        let r = c.studio("transform_group", movement.clone());
        let t = r["accepted_fraction"].as_f64().unwrap();
        println!("{shape} {d} studs {limit}% -> {t}");
        fractions.push(t);
        if limit == 20. {
            let info = c.tool("get_collisions", json!({}));
            near(&info["overlaps"][0]["percent"], 20., 0.005);
            assert_eq!(info["overlaps"][0]["exceeded"], false);
        }
        c.studio("edit_history", json!({"action":"undo"}));
    }
    assert!(
        fractions[0] > 0.
            && fractions[0] < fractions[1]
            && fractions[1] < 0.5
            && fractions[2] == 1.
    );
    assert!(fractions[3] > fractions[0] && fractions[4] < fractions[0]);
    c.studio("set_collisions", config("ellipsoid", 0.8, 100.));
    c.studio("store_pose", json!({}));
    c.tool("set_view", json!({"clip_id":clip,"time_seconds":1./30.}));
    c.studio("transform_group", movement);
    c.studio("set_collisions", config("ellipsoid", 0.8, 20.));
    let report = c.studio(
        "check_collisions",
        json!({"clip_id":clip,"fps":30,"to_seconds":1./30.,"preview_smooth":true}),
    );
    assert!(report["exceeded"].as_u64().unwrap() > 0, "{report}");
    let bad = report["intervals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["exceeded"] == true)
        .unwrap();
    assert!(bad["start"].as_f64().unwrap() > 0. && bad["end"].as_f64().unwrap() < 1. / 30.);
    c.tool("set_view", json!({"clip_id":clip,"time_seconds":0.}));
    let before_save = c.tool("get_collisions", json!({}));
    for row in before_save["bodies"].as_array().unwrap() {
        let orig = initial["bodies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["node_id"] == row["node_id"])
            .unwrap();
        assert_eq!(row["hitbox"], orig["hitbox"]);
        assert_eq!(row["setting"], orig["setting"]);
        assert!(distance(&row["world_center_m"], &orig["world_center_m"]) < 1e-6);
    }
    let path = dir.join("Bone-hitboxes.animproj");
    c.studio("save_project", json!({"path":path}));
    c.studio("open_project", json!({"path":path}));
    let saved = c.tool("get_collisions", json!({}));
    assert_eq!(before_save["bodies"], saved["bodies"]);
    c.studio(
        "render_preview",
        json!({"path":dir.join("boxes.png"),"view":"front","size":640,"hitboxes":true}),
    );
    c.studio(
        "set_collisions",
        json!({"hitboxes":[{"part":arm,"shape":"auto"}]}),
    );
    let reset = c.tool("get_collisions", json!({}));
    let row = reset["bodies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["node_id"] == arm)
        .unwrap();
    assert_eq!(row["hitbox"]["shape"], "auto");
    assert_eq!(row["setting"]["percent"], 20.);
    c.studio("edit_history", json!({"action":"undo"}));
    assert_eq!(
        c.tool("get_collisions", json!({}))["bodies"],
        saved["bodies"]
    );
}

#[test]
fn review_sword_strike_checkpoint_sheet_video_analysis_compare() {
    let mut c = Client::start();
    c.initialize();
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("ANIMATIONAPP_REVIEW_PROOF")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| tmp.path().to_owned());
    let checkpoint = dir.join("Windup.animproj");
    c.studio("create_avatar", json!({"rig":"R15","duration_seconds":1.5}));
    let hand = c.joint("LeftHand");
    let foot = c.joint("LeftFoot");
    let torso = c.joint("UpperTorso");
    let elbow = c.joint("LeftLowerArm");
    let id = c.studio("get_joint_rules", json!({"node_id":elbow}))["joints"][0]["chain_id"].clone();
    c.studio("add_prop",json!({"source":"sword","mount":{"node_id":hand},"offset_m":[0.,0.,0.],"degrees":[0.,0.,90.],"scale":1.05}));
    let lean=[(0.,0.),(0.32,0.12),(0.48,0.22),(0.86,-0.23),(1.06,-0.26),(1.5,0.)].map(|(t,angle)|{
        let q=glam::Quat::from_rotation_y(angle);
        json!({"operation":"upsert","time_seconds":t,"pose":{"node_id":torso,"rotation":q.to_array()}})
    });
    c.studio("edit_keys", json!({"clip_id":0,"operations":lean}));
    let key = |c: &mut Client, t: f32, target: [f32; 3]| {
        c.studio("edit_ik_chain",json!({"chain_id":id,"edit":{"action":"set_goal","clip_id":0,"time_seconds":t,"target":target,"pole":[-1.1,1.0,0.32]}}));
    };
    let other_elbow = c.joint("RightLowerArm");
    let other =
        c.studio("get_joint_rules", json!({"node_id":other_elbow}))["joints"][0]["chain_id"]
            .clone();
    for (t, target) in [
        (0., [0.52, 0.94, -0.21]),
        (0.48, [0.46, 1.10, -0.42]),
        (0.86, [0.67, 0.94, 0.13]),
        (1.06, [0.71, 0.95, 0.23]),
        (1.5, [0.52, 0.94, -0.21]),
    ] {
        c.studio("edit_ik_chain",json!({"chain_id":other,"edit":{"action":"set_goal","clip_id":0,"time_seconds":t,"target":target,"pole":[1.1,0.88,0.42]}}));
    }
    let guard = [-0.58, 1.07, -0.35];
    for (t, v) in [
        (0., guard),
        (0.32, [-0.75, 1.65, -0.18]),
        (0.48, [-0.82, 1.75, -0.04]),
        (0.86, [-0.46, 1.3, -0.57]),
        (1.06, [-0.35, 1.1, -0.43]),
        (1.5, guard),
    ] {
        key(&mut c, t, v);
    }
    let before = c.tool("get_project", json!({}));
    c.studio("create_checkpoint", json!({"path":checkpoint}));
    let saved = std::fs::read(&checkpoint).unwrap();
    assert_eq!(before, c.tool("get_project", json!({})));
    assert!(before["dirty"] == true);
    assert_eq!(
        c.call(
            "create_checkpoint",
            json!({"path":checkpoint,"revision":before["revision"]})
        )["isError"],
        true
    );
    assert_eq!(saved, std::fs::read(&checkpoint).unwrap());
    key(&mut c, 0.86, [-0.19, 1.14, -0.49]);
    key(&mut c, 1.06, [-0.12, 0.99, -0.33]);
    c.studio(
        "set_collisions",
        json!({"settings":[{"part":hand,"targets":[torso],"enabled":true,"percent":10}]}),
    );
    c.studio(
        "apply_range",
        json!({"mode":"smooth","from_seconds":0.,"to_seconds":1.5,"fps":30}),
    );
    let current = c.tool("get_project", json!({}));
    let png = dir.join("Strike.png");
    let sheet = c.studio(
        "render_motion_sheet",
        json!({"path":png,"view":"3d","samples":12,"fps":30,"size":256}),
    );
    assert_eq!(sheet["times_seconds"][11], 1.5);
    let (w, h) = image::image_dimensions(&png).unwrap();
    assert_eq!((w, h), (1040, 840));
    let report = c.studio(
        "analyze_animation",
        json!({"fps":30,"looped":true,"planted_nodes":[foot]}),
    );
    assert_eq!(report["samples"], 46);
    assert_eq!(report["collision_checks_enabled"], true);
    assert!(report["peak_speed_m_s"].as_f64().unwrap() > 0.5);
    assert_eq!(report["issue_count"], 0, "Sword report {report}");
    let rev = current["revision"].clone();
    for bad in [
        json!({"path":png,"revision":rev}),
        json!({"path":dir.join("bad.png"),"samples":25,"revision":rev}),
        json!({"path":dir.join("bad.png"),"revision":0}),
        json!({"path":dir.join("bad.png"),"from_seconds":1.1,"to_seconds":1.0,"revision":rev}),
    ] {
        assert_eq!(c.call("render_motion_sheet", bad)["isError"], true);
    }
    assert!(!dir.join("bad.png").exists());
    let flagged = c.studio(
        "analyze_animation",
        json!({"max_speed_m_s":0.1,"planted_nodes":[hand]}),
    );
    for code in ["speed", "contact_drift"] {
        assert!(
            flagged["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x["type"] == code && x["node_id"] == hand)
        );
    }
    let cmp=c.studio("compare_animation_versions",json!({"baseline_path":checkpoint,"path":dir.join("Compare.png"),"samples":6,"size":192,"view":"front"}));
    assert!(cmp["max_position_m"].as_f64().unwrap() > 0.15);
    assert_eq!(cmp["differences"].as_array().unwrap().len(), 6);
    let clip = dir.join("Strike.avi");
    let video = c.studio(
        "render_animation_video",
        json!({"path":clip,"view":"3d","fps":30,"size":320}),
    );
    assert_eq!(video["frame_count"], 45);
    let data = std::fs::read(&clip).unwrap();
    let u = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!(&data[0..4], b"RIFF");
    assert_eq!(&data[8..12], b"AVI ");
    assert_eq!(u(4) + 8, data.len());
    assert_eq!(u(48), 45);
    assert_eq!(u(132), 30);
    let index = 220 + u(216);
    assert_eq!(&data[index..index + 4], b"idx1");
    assert_eq!(u(index + 4), 45 * 16);
    let mut entries = std::collections::BTreeSet::new();
    for i in 0..45 {
        let j = index + 8 + i * 16;
        let k = 220 + u(j + 8);
        assert_eq!(&data[k..k + 4], b"00dc");
        assert_eq!(u(k + 4), u(j + 12));
        let jpeg = &data[k + 8..k + 8 + u(k + 4)];
        let frame = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).unwrap();
        assert_eq!((frame.width(), frame.height()), (320, 320));
        entries.insert(jpeg);
    }
    assert!(entries.len() > 20);
    assert_eq!(current, c.tool("get_project", json!({})));
    let path = dir.join("Strike.animproj");
    c.studio("save_project", json!({"path":path}));
    c.studio("open_project", json!({"path":checkpoint}));
    let same = c.studio(
        "compare_animation_versions",
        json!({"baseline_path":checkpoint,"path":dir.join("Restored.png"),"samples":3,"size":128}),
    );
    assert!(same["max_position_m"].as_f64().unwrap() < 0.00001);
    assert!(same["max_rotation_deg"].as_f64().unwrap() < 0.001);
}

#[test]
fn body_sword_weight_transfer_feet_wall_and_restore() {
    let mut c = Client::start();
    c.initialize();
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("ANIMATIONAPP_BODY_PROOF")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| tmp.path().to_owned());
    let src = std::path::Path::new("examples/Sword-strike.animproj")
        .canonicalize()
        .unwrap();
    c.studio("open_project", json!({"path":src}));
    let left = c.joint("LeftFoot");
    let right = c.joint("RightFoot");
    let hand = c.joint("RightHand");
    let original = c.tool("get_pose", json!({"time_seconds":0.86}));
    let data = c.studio("get_body_mechanics", json!({}));
    assert_eq!(data["balance"]["mass_kg"], 70.);
    assert_eq!(data["config"]["enabled"], false);
    c.studio("set_full_body_ik", json!({"enabled":true}));
    let loaded = c.studio(
        "set_body_mass",
        json!({"prop_id":0,"mass_kg":2.5,"center_local_m":[0.,0.33,0.]}),
    );
    assert_eq!(loaded["balance"]["mass_kg"], 72.5);
    assert!(distance(&loaded["balance"]["center_m"], &data["balance"]["center_m"]) > 0.01);
    for id in [left, right] {
        c.studio(
            "set_body_contact",
            json!({"node_id":id,"support":true,"from_seconds":0.,"to_seconds":1.5}),
        );
    }
    let wall = [0.66, 1.10, -0.23];
    c.studio("set_body_contact",json!({"node_id":hand,"from_seconds":0.55,"to_seconds":1.04,"ramp_seconds":0.32,"point_m":wall,"normal":[-1.,0.,0.],"lock_rotation":false}));
    for (t, f) in [(0., 0.5), (0.48, 0.34), (0.86, 0.64), (1.5, 0.5)] {
        c.studio(
            "set_weight_shift",
            json!({"time_seconds":t,"supports":[left,right],"fraction":f}),
        );
    }
    let a = c.studio("get_body_mechanics", json!({"time_seconds":0.48}));
    let b = c.studio("get_body_mechanics", json!({"time_seconds":0.86}));
    assert!(a["balance"]["center_m"][0].as_f64().unwrap() < -0.05);
    assert!(b["balance"]["center_m"][0].as_f64().unwrap() > 0.04);
    let pose = c.tool("get_pose", json!({"time_seconds":0.86}));
    let world = |pose: &Value, id: u64| {
        pose["joints"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["node_id"] == id)
            .unwrap()["world_translation"]
            .clone()
    };
    assert!(distance(&world(&pose, hand), &json!(wall)) < 0.0001);
    assert!(distance(&world(&original, hand), &world(&pose, hand)) > 0.1);
    let report = c.studio("analyze_balance", json!({"fps":30,"include_samples":true}));
    assert_eq!(report["issue_count"], 0, "{}", report["issues"]);
    assert_eq!(report["sample_count"], 50);
    assert_eq!(report["no_support_samples"], 0);
    assert!(report["max_contact_error_m"].as_f64().unwrap() < 0.0001);
    assert!(report["max_rotation_error_deg"].as_f64().unwrap() < 0.01);
    assert!(report["max_target_error_m"].as_f64().unwrap() < 0.001);
    let audit = c.studio(
        "analyze_animation",
        json!({"fps":30,"looped":true,"planted_nodes":[left,right]}),
    );
    assert_eq!(audit["issue_count"], 0, "{audit}");
    let timeline = c.studio("get_timeline", json!({}));
    assert_eq!(timeline["body_times_seconds"].as_array().unwrap().len(), 6);
    let file = dir.join("Sword-balance.animproj");
    c.studio("save_project", json!({"path":file}));
    c.studio("open_project", json!({"path":file}));
    let reread = c.studio("get_body_mechanics", json!({"time_seconds":0.86}));
    assert_eq!(b["config"], reread["config"]);
    assert!(distance(&b["balance"]["center_m"], &reread["balance"]["center_m"]) < 0.00001);
    let rev = reread["revision"].clone();
    for bad in [
        json!({"revision":rev,"node_id":left,"support":true,"from_seconds":0.2,"to_seconds":1.}),
        json!({"revision":rev,"node_id":left,"support":true,"from_seconds":0.,"to_seconds":2.}),
        json!({"revision":rev,"node_id":hand,"normal":[0.,0.,0.],"from_seconds":0.55,"to_seconds":1.04}),
    ] {
        assert_eq!(c.call("set_body_contact", bad)["isError"], true);
    }
    assert_eq!(
        c.studio("get_body_mechanics", json!({"time_seconds":0.86})),
        reread
    );
    c.studio(
        "render_motion_sheet",
        json!({"path":dir.join("Balance.png"),"balance":true,"view":"3d","samples":8,"size":256}),
    );
    if std::env::var_os("ANIMATIONAPP_BODY_PROOF").is_some() {
        c.studio(
            "render_animation_video",
            json!({"path":dir.join("Balance.avi"),"balance":true,"view":"3d","fps":30,"size":480}),
        );
    }
    c.studio(
        "set_body_contact",
        json!({"node_id":hand,"from_seconds":0.55,"remove":true}),
    );
    c.studio(
        "set_weight_shift",
        json!({"time_seconds":0.86,"remove":true}),
    );
    c.studio("set_full_body_ik", json!({"enabled":false}));
    let disabled = c.tool("get_pose", json!({"time_seconds":0.86}));
    assert_eq!(disabled["joints"], original["joints"]);
    for _ in 0..3 {
        c.studio("edit_history", json!({"action":"undo"}));
    }
    assert_eq!(
        c.studio("get_body_mechanics", json!({}))["config"],
        b["config"]
    );
    c.studio(
        "set_body_contact",
        json!({"node_id":hand,"from_seconds":0.55,"to_seconds":1.04,"point_m":[10.,1.,0.]}),
    );
    let impossible = c.studio(
        "analyze_balance",
        json!({"from_seconds":0.62,"to_seconds":0.72}),
    );
    assert!(impossible["max_contact_error_m"].as_f64().unwrap() > 5.);
    assert!(impossible["issue_count"].as_u64().unwrap() > 0);
}

#[test]
fn body_reaches_with_pelvis_spine_and_plane() {
    let mut c = Client::start();
    c.initialize();
    c.studio("create_avatar", json!({"rig":"R15","duration_seconds":1}));
    let wrist = c.joint("RightHand");
    let left = c.joint("LeftFoot");
    let right = c.joint("RightFoot");
    let elbow = c.joint("RightLowerArm");
    let pelvis = c.joint("LowerTorso");
    let chest = c.joint("UpperTorso");
    let id = c.studio("get_joint_rules", json!({"node_id":elbow}))["joints"][0]["chain_id"].clone();
    c.studio("edit_ik_chain",json!({"chain_id":id,"edit":{"action":"set_goal","clip_id":0,"time_seconds":0.,"target":[0.48,1.23,-0.74]}}));
    let raw = c.tool("get_pose", json!({"node_ids":[pelvis,chest,wrist]}));
    c.studio(
        "set_full_body_ik",
        json!({"enabled":true,"travel_m":0.18,"lean_deg":18.}),
    );
    for node in [left, right] {
        c.studio("set_body_contact",json!({"node_id":node,"from_seconds":0.,"to_seconds":1.,"point_m":[0.,0.,0.],"normal":[0.,1.,0.],"project_to_plane":true,"support":true}));
    }
    let solved = c.tool("get_pose", json!({"node_ids":[pelvis,chest,wrist]}));
    let error = |x: &Value| {
        distance(
            &x["joints"][2]["world_translation"],
            &json!([0.48, 1.23, -0.74]),
        )
    };
    assert!(
        error(&raw) > 0.09 && error(&solved) < 0.002,
        "{} -> {}",
        error(&raw),
        error(&solved)
    );
    let travel = distance(
        &raw["joints"][0]["world_translation"],
        &solved["joints"][0]["world_translation"],
    );
    assert!(travel > 0.01 && travel < 0.181);
    assert_ne!(
        raw["joints"][1]["local"]["rotation"],
        solved["joints"][1]["local"]["rotation"]
    );
    let status = c.studio("get_body_mechanics", json!({}));
    for pin in status["balance"]["contacts"].as_array().unwrap() {
        assert!(pin["residual_m"].as_f64().unwrap() < 0.0001);
        assert!(pin["point_m"][1].as_f64().unwrap().abs() < 0.0001);
        assert!(pin["point_m"][0].as_f64().unwrap().abs() > 0.1);
    }
}

#[test]
fn graph_sword_layers_arc_bake_and_restore() {
    let mut c = Client::start();
    c.initialize();
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("ANIMATIONAPP_GRAPH_PROOF")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| tmp.path().to_owned());
    let src = std::path::Path::new("examples/Sword-balance.animproj")
        .canonicalize()
        .unwrap();
    c.studio("open_project", json!({"path":src}));
    let hand = c.joint("LeftHand");
    let pose = |c: &mut Client, t: f32| {
        c.tool("get_pose", json!({"time_seconds":t,"node_ids":[hand]}))["joints"][0].clone()
    };
    let raw = pose(&mut c, 0.67);
    let base = c.studio(
        "get_animation_graph",
        json!({"node_id":hand,"channel":"ik_target","axis":1}),
    );
    assert_eq!(base["layers"], json!([]));
    assert!(base["base_curve"]["keys"].as_array().unwrap().len() >= 5);
    let a = c.studio(
        "edit_animation_layer",
        json!({"name":"Blade arc","mask":[hand]}),
    )["layer_id"]
        .clone();
    c.studio("set_motion_arc",json!({"layer_id":a,"node_id":hand,"from_seconds":0.48,"to_seconds":0.86,"bend_m":[-0.018,0.023,-0.03],"handles_x":[0.23,0.72]}));
    let bent = pose(&mut c, 0.67);
    assert!(distance(&bent["world_translation"], &raw["world_translation"]) > 0.03);
    let b = c.studio(
        "edit_animation_layer",
        json!({"name":"Wrist finish","weight":0.8,"mask":[hand]}),
    )["layer_id"]
        .clone();
    let curve = json!({"node_id":hand,"channel":"rotation","axis":2,"keys":[{"time_seconds":0,"value":0,"mode":"ease_in"},{"time_seconds":0.48,"value":6,"mode":"bezier","handles":[[0.42,9],[0.77,-16]]},{"time_seconds":0.86,"value":-14,"mode":"ease_out"},{"time_seconds":1.5,"value":0}]});
    let edited = c.studio("set_graph_curves", json!({"layer_id":b,"curves":[curve]}));
    let wrist = pose(&mut c, 0.67);
    assert_ne!(wrist["local"]["rotation"], bent["local"]["rotation"]);
    assert_eq!(wrist["authored_local"], raw["authored_local"]);
    let mut bad = curve.clone();
    bad["keys"][1]["handles"] = json!([[0.9, 3], [0.2, 1]]);
    for args in [
        json!({"layer_id":b,"revision":edited["revision"],"curves":[bad]}),
        json!({"layer_id":b,"revision":edited["revision"],"curves":[curve,curve]}),
        json!({"layer_id":b,"revision":0,"curves":[curve]}),
    ] {
        assert_eq!(c.call("set_graph_curves", args)["isError"], true);
    }
    assert_eq!(
        edited["layers"],
        c.studio("get_animation_graph", json!({}))["layers"]
    );
    c.studio("edit_animation_layer", json!({"layer_id":b,"solo":true}));
    assert!(
        distance(
            &raw["world_translation"],
            &pose(&mut c, 0.67)["world_translation"]
        ) < 1e-5
    );
    c.studio(
        "edit_animation_layer",
        json!({"layer_id":b,"solo":false,"muted":true}),
    );
    assert_eq!(pose(&mut c, 0.67), bent);
    let locked = c.studio(
        "edit_animation_layer",
        json!({"layer_id":b,"muted":false,"locked":true}),
    );
    assert_eq!(
        c.call(
            "set_graph_curves",
            json!({"layer_id":b,"revision":locked["revision"],"curves":[curve]})
        )["isError"],
        true
    );
    c.studio("edit_animation_layer", json!({"layer_id":b,"locked":false}));
    c.studio("edit_animation_layer", json!({"layer_id":a,"index":1}));
    c.studio("edit_history", json!({"action":"undo"}));
    let state = c.studio(
        "get_animation_graph",
        json!({"node_id":hand,"channel":"ik_target","axis":1}),
    );
    assert_eq!(state["base_curve"], base["base_curve"]);
    assert_eq!(state["layers"], edited["layers"]);
    let motion = c.studio("sample_motion_graph", json!({"node_id":hand,"fps":60}));
    let rows = motion["samples"].as_array().unwrap();
    assert_eq!(rows.len(), 91);
    let pos = |i: usize| {
        glam::Vec3::from(serde_json::from_value::<[f32; 3]>(rows[i]["position_m"].clone()).unwrap())
    };
    let accel = (pos(40) - 2. * pos(39) + pos(38)) * 3600.;
    let actual = glam::Vec3::from(
        serde_json::from_value::<[f32; 3]>(rows[40]["acceleration_m_s2"].clone()).unwrap(),
    );
    assert!(accel.distance(actual) < 0.002);
    let before = pos(40);
    let balance = c.studio("analyze_balance", json!({"fps":30}));
    assert_eq!(balance["issue_count"], 0, "{balance}");
    let checks = c.studio(
        "analyze_animation",
        json!({"fps":30,"looped":true,"planted_nodes":[9,15]}),
    );
    assert_eq!(checks["issue_count"], 0, "{checks}");
    let path = dir.join("Sword-graph.animproj");
    c.studio("save_project", json!({"path":path}));
    c.studio("open_project", json!({"path":path}));
    assert_eq!(
        state["layers"],
        c.studio("get_animation_graph", json!({}))["layers"]
    );
    assert_eq!(pose(&mut c, 0.67), wrist);
    let fk = dir.join("Sword-FK.animproj");
    let current = c.tool("get_project", json!({}));
    let baked = c.studio("bake_animation_layers", json!({"fps":60,"path":fk}));
    assert_eq!(baked["samples"], 91);
    assert_eq!(
        c.call(
            "bake_animation_layers",
            json!({"revision":current["revision"],"path":fk})
        )["isError"],
        true
    );
    assert_eq!(c.tool("get_project", json!({})), current);
    let same = c.studio(
        "compare_animation_versions",
        json!({"path":dir.join("Bake-check.png"),"baseline_path":fk,"samples":16,"size":128}),
    );
    assert!(same["max_position_m"].as_f64().unwrap() < 0.0001, "{same}");
    assert!(same["max_rotation_deg"].as_f64().unwrap() < 0.01);
    c.studio(
        "render_motion_sheet",
        json!({"path":dir.join("Sword-graph.png"),"view":"3d","fps":30,"samples":8,"size":256}),
    );
    if std::env::var_os("ANIMATIONAPP_GRAPH_PROOF").is_some() {
        c.studio(
            "render_animation_video",
            json!({"path":dir.join("Sword-graph.avi"),"view":"3d","size":480,"fps":30}),
        );
        c.studio("compare_animation_versions",json!({"path":dir.join("Changes.png"),"baseline_path":src,"samples":6,"size":224,"from_seconds":0.4,"to_seconds":1.0}));
    }
    c.tool("set_view", json!({"clip_id":0,"time_seconds":0.86}));
    let start = pose(&mut c, 0.86);
    c.studio("store_pose", json!({}));
    assert!(
        distance(
            &pose(&mut c, 0.86)["local"]["rotation"],
            &start["local"]["rotation"]
        ) < 1e-5
    );
    c.studio("open_project", json!({"path":fk}));
    assert_eq!(
        c.studio("get_animation_graph", json!({}))["layers"],
        json!([])
    );
    let sampled = c.studio("sample_motion_graph", json!({"node_id":hand,"fps":60}));
    let fk_point = glam::Vec3::from(
        serde_json::from_value::<[f32; 3]>(sampled["samples"][40]["position_m"].clone()).unwrap(),
    );
    assert!(before.distance(fk_point) < 0.0001);
    for (a, b) in rows.iter().zip(sampled["samples"].as_array().unwrap()) {
        assert!(distance(&a["position_m"], &b["position_m"]) < 0.0001);
    }
}

#[test]
fn dynamics_sword_motion_phases_and_hits() {
    let mut c = Client::start();
    c.initialize();
    let temp = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("ANIMATIONAPP_COMBAT_PROOF")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| temp.path().to_owned());
    let src = std::path::Path::new("examples/Sword-graph.animproj")
        .canonicalize()
        .unwrap();
    c.studio("open_project", json!({"path":src}));
    let initial = c.studio("get_animation_graph", json!({}));
    let before = c.studio("get_combat_track", json!({}));
    assert_eq!(before["saved"], false);
    let args = json!({"driver_id":6,"node_ids":[6,3],"channel":"rotation","axes":[0.35,0.32,1],"from_seconds":0.2,"to_seconds":1.1,"delay_ms":18,"stagger_ms":55,"frequency_hz":4.6,"damping":0.62,"falloff":0.38,"inertia":0.16,"release_seconds":0.72,"follow_through":0.6,"limit":12,"fade_ms":120,"fps":60});
    let mut bad = args.clone();
    bad["node_ids"] = json!([6, 6]);
    bad["revision"] = initial["revision"].clone();
    assert_eq!(c.call("apply_secondary_motion", bad)["isError"], true);
    let preview = c.studio("preview_secondary_motion", args.clone());
    assert_eq!(preview["times_seconds"].as_array().unwrap().len(), 55);
    assert_eq!(preview["responses"][1]["delay_ms"], 73.0);
    assert!(preview["responses"][0]["peak"].as_f64().unwrap() > 1.);
    let ik = c.studio(
        "preview_secondary_motion",
        json!({"driver_id":6,"channel":"ik_target","axes":[1,0,1],"limit":0.02}),
    );
    assert!(
        ik["responses"][0]["offsets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v[1] == 0.0)
    );
    assert!(ik["responses"][0]["peak"].as_f64().unwrap() <= 0.02001);
    assert_eq!(c.studio("get_animation_graph", json!({})), initial);
    let pose = |c: &mut Client, t: f32| {
        c.tool("get_pose",json!({"time_seconds":t,"node_ids":[6]}))["joints"][0]["local"]["rotation"].clone()
    };
    let wrist = pose(&mut c, 0.72);
    let recovery = pose(&mut c, 1.21);
    let result = c.studio("apply_secondary_motion", args.clone());
    assert_eq!(result["layer_id"], 2);
    assert_eq!(result["samples"], 55);
    let updated = pose(&mut c, 0.72);
    assert!(distance(&wrist, &updated) > 0.001);
    assert_eq!(recovery, pose(&mut c, 1.21));
    let mut stale = args.clone();
    stale["revision"] = initial["revision"].clone();
    assert_eq!(c.call("apply_secondary_motion", stale)["isError"], true);
    c.studio("edit_history", json!({"action":"undo"}));
    assert_eq!(wrist, pose(&mut c, 0.72));
    c.studio("edit_history", json!({"action":"redo"}));
    assert_eq!(updated, pose(&mut c, 0.72));
    let track = json!({"start":0,"active_start":0.55,"active_end":0.85,"end":1.5,"prop_id":0,"guard_m":[0,0.135,0],"tip_m":[0,0.916,0],"radius_m":0.035,"events":[{"name":"Whoosh","time_seconds":0.51},{"name":"Impact","time_seconds":0.72},{"name":"ComboOpen","time_seconds":0.97}],"targets":[{"name":"Dummy","center_m":[-0.84,2,-0.405],"radius_m":0.065},{"name":"Miss","center_m":[1.5,1.9,0.2],"radius_m":0.12}]});
    let mut invalid = track.clone();
    invalid["active_end"] = json!(0.1);
    let rev = c.tool("get_project", json!({}))["revision"].clone();
    assert_eq!(
        c.call("set_combat_track", json!({"revision":rev,"attack":invalid}))["isError"],
        true
    );
    let mut early = track.clone();
    early["active_start"] = json!(0.1);
    early["active_end"] = json!(0.23);
    let miss = c.studio("analyze_weapon_sweep", json!({"attack":early,"fps":120}));
    assert_eq!(miss["hits"], json!([]));
    assert_eq!(c.studio("get_combat_track", json!({}))["saved"], false);
    let saved = c.studio("set_combat_track", json!({"attack":track}));
    let events = c.studio(
        "get_combat_track",
        json!({"from_seconds":0.51,"to_seconds":0.72}),
    );
    assert_eq!(events["events"].as_array().unwrap().len(), 1);
    assert_eq!(events["events"][0]["name"], "Impact");
    let report = c.studio("analyze_weapon_sweep", json!({"fps":120}));
    assert_eq!(report["hits"].as_array().unwrap().len(), 1);
    let hit = &report["hits"][0];
    assert_eq!(hit["target"], "Dummy");
    assert!(
        hit["first_seconds"].as_f64().unwrap() < 0.72
            && hit["last_seconds"].as_f64().unwrap() > 0.72
    );
    assert!(report["peak_tip_m_s"].as_f64().unwrap() > 5.);
    assert_eq!(
        saved["attack"],
        c.studio("get_timeline", json!({}))["combat"]
    );
    let checks = c.studio(
        "analyze_animation",
        json!({"fps":30,"looped":true,"planted_nodes":[9,15]}),
    );
    assert_eq!(checks["issue_count"], 0, "{checks}");
    assert_eq!(
        c.studio("analyze_balance", json!({"fps":30}))["issue_count"],
        0
    );
    let file = dir.join("Sword-combat.animproj");
    let fk = dir.join("Sword-combat-FK.animproj");
    c.studio("save_project", json!({"path":file}));
    c.studio("open_project", json!({"path":file}));
    assert_eq!(
        c.studio("get_combat_track", json!({}))["attack"],
        saved["attack"]
    );
    assert_eq!(
        c.studio("analyze_weapon_sweep", json!({}))["hits"],
        report["hits"]
    );
    assert_eq!(updated, pose(&mut c, 0.72));
    c.studio("bake_animation_layers", json!({"fps":60,"path":fk}));
    if std::env::var_os("ANIMATIONAPP_COMBAT_PROOF").is_some() {
        c.studio("render_motion_sheet",json!({"path":dir.join("Sword-combat.png"),"view":"3d","samples":8,"fps":30,"size":256}));
        c.studio(
            "render_animation_video",
            json!({"path":dir.join("Sword-combat.avi"),"view":"3d","size":480,"fps":30}),
        );
    }
    c.studio("remove_prop", json!({"prop_id":0}));
    assert!(c.studio("get_combat_track", json!({}))["attack"]["prop_id"].is_null());
    c.studio("edit_history", json!({"action":"undo"}));
    assert_eq!(
        c.studio("get_combat_track", json!({}))["attack"],
        saved["attack"]
    );
    c.studio("set_combat_track", json!({"remove":true}));
    assert_eq!(c.studio("get_combat_track", json!({}))["saved"], false);
    c.studio("open_project", json!({"path":fk}));
    assert_eq!(
        c.studio("get_combat_track", json!({}))["attack"],
        saved["attack"]
    );
    let baked = c.studio("analyze_weapon_sweep", json!({}));
    assert_eq!(baked["hits"].as_array().unwrap().len(), 1);
    assert!(
        (baked["hits"][0]["first_seconds"].as_f64().unwrap()
            - hit["first_seconds"].as_f64().unwrap())
        .abs()
            < 0.005
    );
}

#[test]
fn production_sword_montage_library_and_transfer() {
    let mut c = Client::start();
    c.initialize();
    let temp = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("ANIMATIONAPP_MONTAGE_PROOF")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| temp.path().to_owned());
    let src = std::path::Path::new("examples/Sword-combat.animproj")
        .canonicalize()
        .unwrap();
    c.studio("open_project", json!({"path":src}));
    let base = c.tool("get_project", json!({}));
    let plan = json!({"name":"Double strike","fps":60,"root_id":0,"root_mode":"extract","loop_seconds":0.12,"parts":[{"label":"Strike","clip_id":0,"from_seconds":0,"to_seconds":1.3,"speed":1,"blend_seconds":0,"combo":[0.93,1.19],"cancel":[1.1,1.27],"travel_m":[0,0,-0.15]},{"label":"Finish","clip_id":0,"from_seconds":0,"to_seconds":1.5,"speed":1.25,"blend_seconds":0.2,"combo":null,"cancel":[1.15,1.4],"travel_m":[0,0,-0.25]}]});
    let mut invalid = plan.clone();
    invalid["parts"][1]["blend_seconds"] = json!(1.35);
    assert_eq!(
        c.call(
            "preview_montage",
            json!({"revision":base["revision"],"plan":invalid})
        )["isError"],
        true
    );
    let preview = c.studio("preview_montage", json!({"plan":plan,"check_hits":true}));
    assert_eq!(preview["hits"].as_array().unwrap().len(), 2);
    assert_eq!(preview["combat"]["events"].as_array().unwrap().len(), 6);
    assert!(preview["seam_m"].as_f64().unwrap() < 0.00001);
    assert!(preview["seam_deg"].as_f64().unwrap() < 0.001);
    let double = dir.join("Sword-combo.animproj");
    let r6 = dir.join("Sword-R6.animproj");
    let mirror = dir.join("Sword-mirror.animproj");
    let built = c.studio("build_montage", json!({"plan":plan,"path":double}));
    assert_eq!(built["combat"], preview["combat"]);
    assert!((built["duration_seconds"].as_f64().unwrap() - 2.3).abs() < 0.0001);
    assert_eq!(
        c.call(
            "build_montage",
            json!({"revision":base["revision"],"plan":plan,"path":double})
        )["isError"],
        true
    );
    let custom_rig = std::path::Path::new("examples/demo-rig.glb")
        .canonicalize()
        .unwrap();
    let glb = c.studio(
        "retarget_animation",
        json!({"target":custom_rig,"amplitude":0.9,"path":dir.join("Custom.animproj")}),
    );
    assert_eq!(glb["mapping"]["pairs"].as_array().unwrap().len(), 9);
    let map = c.studio("get_retarget_map", json!({"target":"R6"}));
    assert_eq!(map["mapping"]["pairs"].as_array().unwrap().len(), 7);
    let custom = c.studio(
        "get_retarget_map",
        json!({"target":src,"mapping":[[6,12],[12,6]]}),
    );
    assert!(
        custom["mapping"]["pairs"]
            .as_array()
            .unwrap()
            .contains(&json!([6, 12]))
    );
    assert_eq!(
        c.call(
            "get_retarget_map",
            json!({"revision":base["revision"],"target":"R6","mapping":[[0,0],[2,0]]})
        )["isError"],
        true
    );
    let hit = |v: &Value, time: f64| {
        assert!(
            v["first_seconds"].as_f64().unwrap() <= time
                && v["last_seconds"].as_f64().unwrap() >= time,
            "{v}"
        );
        assert_eq!(v["target"], "Dummy");
    };
    let ret = c.studio(
        "retarget_animation",
        json!({"target":"R6","path":r6,"check_hits":true}),
    );
    hit(&ret["hits"][0], 0.72);
    let variant = c.studio(
        "retarget_animation",
        json!({"mirror":true,"speed":1.2,"path":mirror,"check_hits":true}),
    );
    hit(&variant["hits"][0], 0.6);
    assert_eq!(c.tool("get_project", json!({})), base);
    c.tool("set_view", json!({"clip_id":0,"time_seconds":0.72}));
    c.studio(
        "edit_library_pose",
        json!({"action":"capture","name":"Impact"}),
    );
    let lib = dir.join("Library.animproj");
    c.studio("save_project", json!({"path":lib}));
    c.studio("open_project", json!({"path":lib}));
    assert_eq!(
        c.studio("list_library_poses", json!({}))["names"],
        json!(["Impact"])
    );
    c.studio(
        "edit_library_pose",
        json!({"action":"rename","name":"Impact","new_name":"Hit"}),
    );
    c.tool("set_view", json!({"clip_id":0,"time_seconds":0.13}));
    let read = |c: &mut Client| {
        c.tool("get_pose", json!({"time_seconds":0.13,"node_ids":[6,12]}))["joints"].clone()
    };
    let before = read(&mut c);
    c.studio(
        "edit_library_pose",
        json!({"action":"apply","name":"Hit","mirror":true,"weight":0.6}),
    );
    assert_ne!(read(&mut c), before);
    c.studio("edit_history", json!({"action":"undo"}));
    assert_eq!(read(&mut c), before);
    assert_eq!(
        c.studio("edit_library_pose", json!({"action":"remove","name":"Hit"}))["names"],
        json!([])
    );
    c.studio("open_project", json!({"path":r6}));
    let mount = c.studio("list_props", json!({}));
    assert_eq!(mount["props"][0]["mount"]["node_id"], c.joint("Left Arm"));
    hit(
        &c.studio("analyze_weapon_sweep", json!({}))["hits"][0],
        0.72,
    );
    let back = c.studio("retarget_animation", json!({"target":"R15"}));
    assert_eq!(back["props"], 1);
    c.studio("open_project", json!({"path":mirror}));
    let mount = c.studio("list_props", json!({}));
    assert_eq!(mount["props"][0]["mount"]["node_id"], c.joint("RightHand"));
    c.studio("open_project", json!({"path":double}));
    let timing = c.studio("get_montage", json!({"time_seconds":1.14}));
    assert_eq!(timing["combo_open"], json!([0]));
    assert_eq!(timing["cancel_open"], json!([0]));
    for (t, kind, buffer, accept) in [
        (0.86, "combo", 100, true),
        (0.86, "combo", 0, false),
        (1.12, "cancel", 0, true),
        (0.98, "cancel", 500, false),
        (1.28, "combo", 0, false),
    ] {
        let r = c.studio(
            "evaluate_combo",
            json!({"time_seconds":t,"kind":kind,"section":0,"buffer_ms":buffer}),
        );
        assert_eq!(r["input"]["accepted"], accept);
    }
    let rm = c.studio("sample_root_motion", json!({}));
    assert_eq!(
        rm["samples"].as_array().unwrap().last().unwrap(),
        &preview["root_end"]
    );
    assert!(preview["root_end"]["translation_m"][2].as_f64().unwrap() < -0.38);
    let live = c.studio("sample_root_motion", json!({"live":true,"fps":60}));
    assert!(
        live["samples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["translation_m"][2].as_f64().unwrap().abs() < 0.00001)
    );
    let scan = c.studio("analyze_weapon_sweep", json!({"fps":240}));
    assert_eq!(scan["hits"].as_array().unwrap().len(), 2);
    hit(&scan["hits"][0], 0.72);
    hit(&scan["hits"][1], 1.676);
    if std::env::var_os("ANIMATIONAPP_MONTAGE_PROOF").is_some() {
        c.studio("render_motion_sheet",json!({"path":dir.join("Sword-combo.png"),"view":"3d","samples":12,"fps":30,"size":240}));
        c.studio(
            "render_animation_video",
            json!({"path":dir.join("Sword-combo.avi"),"view":"3d","size":480,"fps":30}),
        );
    }
}

#[test]
fn finish_sword_camera_delivery() {
    let mut c = Client::start();
    c.initialize();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let file = |n: &str| {
        std::path::Path::new("examples")
            .join(n)
            .canonicalize()
            .unwrap()
    };
    let src = file("Sword-combo.animproj");
    let original = file("Sword-combat.animproj");
    c.studio("open_project", json!({"path":src}));
    let raw = c.studio("get_combat_track", json!({}))["attack"].clone();
    let proposal = c.studio("get_cinematic", json!({}));
    assert_eq!(proposal["saved"], false);
    let reel = proposal["reel"].clone();
    assert_eq!(reel["accents"].as_array().unwrap().len(), 2);
    let mut broken = reel.clone();
    broken["keys"][1]["time_seconds"] = json!(0.);
    assert_eq!(
        c.call(
            "set_cinematic",
            json!({"revision":proposal["revision"],"reel":broken})
        )["isError"],
        true
    );
    c.studio("set_cinematic", json!({"reel":reel}));
    c.studio("edit_history", json!({"action":"undo"}));
    assert_eq!(c.studio("get_cinematic", json!({}))["saved"], false);
    c.studio("edit_history", json!({"action":"redo"}));
    let sample = c.studio("sample_cinematic", json!({"fps":60,"display_seconds":0.88}));
    let times = sample["samples"].as_array().unwrap();
    assert!(
        times
            .windows(2)
            .all(|x| x[0]["source_seconds"].as_f64().unwrap()
                <= x[1]["source_seconds"].as_f64().unwrap())
    );
    assert_eq!(sample["shot"]["frozen"], true);
    let frozen = sample["shot"]["source_seconds"].as_f64().unwrap();
    assert!((frozen - 0.72).abs() < 1e-5);
    assert_ne!(sample["shot"]["shake_m"], json!([0.0, 0.0, 0.0]));
    assert_eq!(times.last().unwrap()["cut_index"], 2);
    assert_eq!(c.studio("get_combat_track", json!({}))["attack"], raw);
    let pic = dir.join("Hit.png");
    c.studio(
        "render_cinematic",
        json!({"path":pic,"display_seconds":0.88,"size":192}),
    );
    let bytes = std::fs::read(&pic).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    let mut still = reel.clone();
    still["trail_seconds"] = json!(0.);
    let flat = dir.join("NoTrail.png");
    c.studio(
        "render_cinematic",
        json!({"path":flat,"display_seconds":0.88,"size":192,"reel":still}),
    );
    assert_ne!(std::fs::read(flat).unwrap(), bytes);
    let movie = dir.join("Shot.avi");
    c.studio("render_cinematic", json!({"path":movie,"fps":4,"size":128}));
    assert_eq!(&std::fs::read(movie).unwrap()[..4], b"RIFF");
    let out = dir.join("Game.animproj");
    let rev = c.tool("get_project", json!({}))["revision"].clone();
    let reduced = c.studio(
        "optimize_animation",
        json!({"fps":60,"position_m":0.002,"angle_deg":0.25,"path":out}),
    );
    assert!(
        reduced["output_keys"].as_u64().unwrap()
            < reduced["source_track_keys"].as_u64().unwrap() / 2
    );
    let err = c.studio("measure_animation_error", json!({"path":out,"fps":60}))["error"].clone();
    for (k, max) in [
        ("max_position_m", 0.002),
        ("max_blade_m", 0.002),
        ("max_angle_deg", 0.25),
    ] {
        assert!(err[k].as_f64().unwrap() <= max, "{err}");
    }
    assert_eq!(
        c.call("export_gameplay_json", json!({"revision":rev,"path":pic}))["isError"],
        true
    );
    let audit = c.studio(
        "audit_clips",
        json!({"fps":30,"looped":true,"projects":[original,out]}),
    );
    assert_eq!(audit["clips"].as_array().unwrap().len(), 3);
    assert_eq!(audit["passed"], true, "{audit}");
    assert_eq!(audit["clips"][2]["hits"].as_array().unwrap().len(), 2);
    let invalid = c.studio(
        "audit_clips",
        json!({"clip_ids":[],"projects":[dir.join("missing.animproj")]}),
    );
    assert_eq!(invalid["passed"], false);
    c.studio("open_project", json!({"path":out}));
    assert_eq!(c.studio("get_cinematic", json!({}))["reel"], reel);
    let data = dir.join("Combo.json");
    c.studio("export_gameplay_json", json!({"path":data}));
    let obj: Value = serde_json::from_slice(&std::fs::read(&data).unwrap()).unwrap();
    let clip = &obj["clips"][0];
    assert_eq!(clip["events"], raw["events"]);
    assert_eq!(clip["hit_windows"].as_array().unwrap().len(), 2);
    assert_eq!(clip["sections"].as_array().unwrap().len(), 2);
    assert_eq!(clip["root_motion"]["mode"], "extract");
    assert!(clip["root_motion"]["samples"].as_array().unwrap().len() > 100);
    let mut wrong = raw;
    wrong["events"][1]["time_seconds"] = json!(0.6);
    c.studio("set_combat_track", json!({"attack":wrong}));
    let bad = c.studio("audit_clips", json!({"fps":30}));
    assert_eq!(bad["passed"], false);
    assert_eq!(
        bad["clips"][0]["contact_issues"][0]["type"],
        "unmatched_impact"
    );
}
