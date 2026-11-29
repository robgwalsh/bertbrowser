//! Against whatever phone is plugged in, **reading only**. Ignored unless asked for:
//! `cargo test -p bb-devices --test all real_device -- --ignored --nocapture`.

use std::sync::Arc;
use std::time::Instant;

use bb_base::cancel::CancelToken;
use bb_devices::wpd::WpdDevices;
use bb_devices::{DevicePath, Devices};

#[test]
#[ignore = "reads the device plugged into this machine"]
fn list_the_connected_devices_and_time_their_camera_roll() {
    let devices = Devices::new(Arc::new(WpdDevices::new()));
    let started = Instant::now();
    let found = devices.devices();
    println!("{} device(s) in {:?}", found.len(), started.elapsed());
    for d in &found {
        println!("  {} key={} pnp={}", d.name, d.key, d.pnp_id);
        let root = DevicePath::new(&d.key, Vec::new());
        let t = Instant::now();
        let storages = match devices.list(&root, &CancelToken::none()) {
            Ok(s) => s,
            Err(e) => {
                println!("    storages failed: {e}");
                continue;
            }
        };
        println!("    {} storage(s) in {:?}", storages.len(), t.elapsed());
        for s in storages.iter() {
            let storage = root.join(&s.name);
            let t = Instant::now();
            match devices.list(&storage, &CancelToken::none()) {
                Ok(top) => println!(
                    "    {}: {} entries in {:?}: {:?}",
                    s.name,
                    top.len(),
                    t.elapsed(),
                    top.iter()
                        .take(12)
                        .map(|o| o.name.as_str())
                        .collect::<Vec<_>>()
                ),
                Err(e) => println!("    {}: failed {e}", s.name),
            }
            let camera = storage.join("DCIM").join("Camera");
            let t = Instant::now();
            match devices.list(&camera, &CancelToken::none()) {
                Ok(photos) => {
                    println!(
                        "    DCIM\\Camera: {} entries in {:?}",
                        photos.len(),
                        t.elapsed()
                    );
                    for p in photos.iter().take(3) {
                        println!(
                            "      {} {} bytes modified {:?} pid={}",
                            p.name, p.size, p.modified, p.persistent_id
                        );
                    }
                    if let Some(first) = photos.iter().find(|p| !p.is_folder) {
                        let (session, object) = devices
                            .resolve(&camera.join(&first.name), &CancelToken::none())
                            .unwrap();
                        let t = Instant::now();
                        let thumb = session.thumbnail(&object.id);
                        println!(
                            "      thumbnail of {}: {:?} in {:?}",
                            first.name,
                            thumb.as_ref().map(|t| t.as_ref().map(Vec::len)),
                            t.elapsed()
                        );
                        let t = Instant::now();
                        let mut head = Vec::new();
                        let read = session.read(
                            &object.id,
                            Some(64 << 10),
                            &mut |c| {
                                head.extend_from_slice(c);
                                Ok(())
                            },
                            &CancelToken::none(),
                        );
                        println!(
                            "      first 64 KB: {:?} in {:?}, starts {:02x?}",
                            read,
                            t.elapsed(),
                            &head[..head.len().min(4)]
                        );
                    }
                }
                Err(e) => println!("    DCIM\\Camera: {e}"),
            }
        }
    }
}
