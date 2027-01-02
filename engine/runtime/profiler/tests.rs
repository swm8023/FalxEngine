#[cfg(not(feature = "profiler"))]
#[allow(unused_imports, unused_mut)]
#[test]
fn stripped_macros_do_not_evaluate_arguments() {
    use crate::profiler;

    let mut side_effects = 0_u32;
    crate::profile_scope!(profiler::MODULE_CPU, {
        side_effects += 1;
        "NEVER_EVALUATED_SCOPE"
    });
    crate::profile_scope!(
        profiler::MODULE_CPU,
        {
            side_effects += 1;
            "NEVER_EVALUATED_SCOPE_FRAME"
        },
        {
            side_effects += 1;
            42_u64
        }
    );
    crate::profile_counter!(
        profiler::MODULE_RENDERING,
        "Rendering",
        {
            side_effects += 1;
            "NEVER_EVALUATED_COUNTER"
        },
        "tris",
        {
            side_effects += 1;
            123_u64
        }
    );
    crate::profile_counter_add!(
        profiler::MODULE_RENDERING,
        "Rendering",
        "NEVER_EVALUATED_ADD",
        "",
        {
            side_effects += 1;
            5_u64
        }
    );
    crate::profile_marker!(profiler::MODULE_CPU, {
        side_effects += 1;
        "NEVER_EVALUATED_MARKER"
    });
    crate::profile_thread!({
        side_effects += 1;
        "NEVER_EVALUATED_THREAD"
    });
    crate::profile_set_frame!({
        side_effects += 1;
        7_u64
    });

    assert_eq!(
        side_effects, 0,
        "all profiler macros must perform zero argument evaluation when profiler feature is off"
    );
}

#[cfg(feature = "profiler")]
pub(crate) mod enabled_tests {
    use crate::profiler::*;
    use std::sync::Mutex;

    // Serialize tests that manipulate the process-wide profiler session.
    pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn custom_module_nested_early_return_and_binary_roundtrip() {
        let _guard = TEST_LOCK.lock().unwrap();
        set_queue_limits(256, 16 * 1024 * 1024);
        configure_target(PlatformKind::WindowsDx12, "TestTarget", "TestGPU");
        set_gpu_capabilities(true, false, Some("TestGPU"));

        let custom_mod = register_module("Physics", 0x22c55eff);
        assert!(custom_mod >= 3);
        let custom_counter = register_counter_track(
            custom_mod,
            "Physics",
            "Active Bodies",
            "bodies",
            0x22c55eff,
            COUNTER_SEMANTIC_RESET_PER_FRAME,
        );

        let sid = start_session(CAT_ALL);
        crate::profile_thread!("Game");
        crate::profile_set_frame!(100);

        fn early_exit(module_id: u16) -> Result<(), &'static str> {
            crate::profile_scope!(module_id, "OuterScope");
            {
                crate::profile_scope!(module_id, "InnerEarlyReturn");
                return Err("boom");
            }
        }
        assert!(early_exit(MODULE_CPU).is_err());

        record_counter_on_track(custom_counter, custom_mod, 42.0, 0, Some(100));
        record_counter_on_track(
            custom_counter,
            custom_mod,
            f64::NAN,
            COUNTER_SAMPLE_MISSING,
            Some(101),
        );
        crate::profile_marker!(custom_mod, "SceneSwitch", 100);
        record_rendering_frame_counts(
            100,
            RenderingFrameCounts {
                draw_calls: 12,
                indirect_draw_calls: 0,
                triangles: 3456,
                dispatches: 2,
                render_passes: 4,
            },
        );
        record_gpu_scopes(
            sid,
            100,
            7,
            &[GpuScopeInput {
                session_id: sid,
                queue_id: 0,
                frame_id: 100,
                submission_id: 7,
                work_kind: GpuWorkKind::Graphics,
                flags: GPU_SCOPE_FLAG_MERGED_GROUP | GPU_SCOPE_FLAG_APPROX_CLOCK,
                name: "ForwardOpaque+2passes",
                group: "View_0",
                start_ns: 10_000,
                end_ns: 25_000,
                member_passes: &[
                    "ForwardOpaque".into(),
                    "Skybox".into(),
                    "Transparent".into(),
                ],
            }],
            Some((10_000, 25_000)),
            true,
        );
        record_frame_summary(100, 1_000, 17_000, 4_000, 7);

        // Late GPU scope from stale session must be ignored.
        record_gpu_scopes(
            sid + 999,
            100,
            8,
            &[GpuScopeInput {
                session_id: sid + 999,
                queue_id: 0,
                frame_id: 100,
                submission_id: 8,
                work_kind: GpuWorkKind::Compute,
                flags: 0,
                name: "StaleSessionPass",
                group: "",
                start_ns: 0,
                end_ns: 100,
                member_passes: &[],
            }],
            None,
            true,
        );

        stop_session(SessionEndReason::Stopped);
        let raw_chunks = drain_chunks();
        assert!(raw_chunks.len() >= 3);

        // Encode indexed standalone .fprof file and decode back.
        let file_bytes = encode_indexed_file(sid, &raw_chunks).expect("encode indexed file");
        let decoded = decode_file(&file_bytes).expect("decode file");
        assert!(!decoded.truncated);
        assert!(decoded.index.is_some());

        let mut strings = std::collections::HashMap::new();
        let mut cpu_names = Vec::new();
        let mut gpu_members = Vec::new();
        let mut marker_names = Vec::new();
        let mut saw_missing_counter = false;
        let mut saw_sentinel = false;

        for ch in &decoded.chunks {
            match &ch.payload {
                ProfilerChunkPayload::SessionHeader(h) => {
                    assert_eq!(h.sentinel, PROFILER_RUNTIME_SENTINEL);
                    saw_sentinel = true;
                    for s in &h.metadata.strings {
                        strings.insert(s.id, s.text.clone());
                    }
                }
                ProfilerChunkPayload::MetadataDelta(d) => {
                    for s in &d.strings {
                        strings.insert(s.id, s.text.clone());
                    }
                }
                ProfilerChunkPayload::EventBatch(b) => {
                    for s in &b.cpu_scopes {
                        cpu_names.push((strings[&s.name_str].clone(), s.depth, s.frame_id));
                    }
                    for g in &b.gpu_scopes {
                        assert_ne!(strings[&g.name_str], "StaleSessionPass");
                        for &mid in &g.member_pass_strs {
                            gpu_members.push(strings[&mid].clone());
                        }
                    }
                    for c in &b.counters {
                        if (c.sample_flags & COUNTER_SAMPLE_MISSING) != 0 {
                            saw_missing_counter = true;
                        }
                    }
                    for m in &b.markers {
                        marker_names.push(strings[&m.name_str].clone());
                    }
                }
                _ => {}
            }
        }

        assert!(saw_sentinel);
        assert!(cpu_names.iter().any(|(n, d, f)| n == "OuterScope" && *d == 0 && *f == 100));
        assert!(
            cpu_names
                .iter()
                .any(|(n, d, f)| n == "InnerEarlyReturn" && *d == 1 && *f == 100)
        );
        assert_eq!(gpu_members, vec!["ForwardOpaque", "Skybox", "Transparent"]);
        assert!(marker_names.contains(&"SceneSwitch".to_owned()));
        assert!(saw_missing_counter);
    }

    #[test]
    fn category_filtering_and_bounded_queue_drop_tracking() {
        let _guard = TEST_LOCK.lock().unwrap();
        // Force tiny queue cap (2 chunks) so subsequent batches drop without blocking.
        set_queue_limits(2, 64 * 1024);
        let sid = start_session(CAT_CPU);
        crate::profile_thread!("Worker");

        // Rendering category disabled -> must emit no rendering counter samples.
        record_rendering_frame_counts(
            1,
            RenderingFrameCounts {
                draw_calls: 99,
                indirect_draw_calls: 0,
                triangles: 999,
                dispatches: 1,
                render_passes: 2,
            },
        );

        for i in 0..8_u64 {
            crate::profile_set_frame!(i);
            {
                crate::profile_scope!(MODULE_CPU, "HeavyStep");
            }
            flush_current_thread();
        }

        // Drain first 2 chunks (SessionHeader + Metadata/Batch) so space opens up.
        let first = drain_chunks();
        assert!(!first.is_empty());

        // Emit one more batch -> must carry dropped_batches > 0 and CHUNK_FLAG_HAS_DROPPED_GAP.
        {
            crate::profile_scope!(MODULE_CPU, "AfterBackpressure");
        }
        flush_current_thread();
        stop_session(SessionEndReason::Stopped);
        let rest = drain_chunks();

        let mut saw_gap_flag = false;
        let mut saw_dropped = false;
        let mut saw_rendering_counter = false;
        for raw in first.iter().chain(rest.iter()) {
            let (ch, _) = decode_chunk(raw).expect("decode chunk");
            if (ch.header.flags & CHUNK_FLAG_HAS_DROPPED_GAP) != 0 {
                saw_gap_flag = true;
            }
            if let ProfilerChunkPayload::EventBatch(b) = ch.payload {
                if b.dropped_batches > 0 && b.dropped_events > 0 {
                    saw_dropped = true;
                }
                if b.counters.iter().any(|c| c.module_id == MODULE_RENDERING) {
                    saw_rendering_counter = true;
                }
            }
        }
        assert!(sid > 0);
        assert!(saw_gap_flag && saw_dropped, "expected drop gap metadata under backpressure");
        assert!(!saw_rendering_counter, "disabled Rendering category must not record");
        set_queue_limits(256, 16 * 1024 * 1024);
    }

    #[test]
    fn protocol_handles_extension_chunks_truncation_and_corrupt_rejection() {
        let _guard = TEST_LOCK.lock().unwrap();
        let c1 = encode_chunk(
            9,
            0,
            0,
            10,
            20,
            &ProfilerChunkPayload::MetadataDelta(MetadataDelta {
                strings: vec![StringDef {
                    id: 1,
                    text: "Hello".into(),
                }],
                modules: Vec::new(),
                tracks: Vec::new(),
            }),
        );
        let ext = encode_chunk(
            9,
            1,
            0,
            20,
            30,
            &ProfilerChunkPayload::Extension {
                kind: CHUNK_KIND_EXTENSION_BASE + 7,
                bytes: vec![1, 2, 3, 4, 5],
            },
        );
        let full = encode_indexed_file(9, &[c1.clone(), ext.clone()]).expect("indexed file");
        let parsed = decode_file(&full).expect("decode indexed with extension");
        assert!(!parsed.truncated);
        assert_eq!(parsed.chunks.len(), 2);
        assert!(matches!(
            parsed.chunks[1].payload,
            ProfilerChunkPayload::Extension { kind, .. } if kind == CHUNK_KIND_EXTENSION_BASE + 7
        ));

        // Truncate midway through second chunk: must recover chunk 1 and flag truncated=true.
        let mut trunc = Vec::new();
        trunc.extend_from_slice(&c1);
        trunc.extend_from_slice(&ext[..CHUNK_HEADER_BYTES + 2]);
        let recovered = decode_file(&trunc).expect("recover intact prefix");
        assert!(recovered.truncated);
        assert_eq!(recovered.chunks.len(), 1);
        assert_eq!(recovered.truncated_at_offset, Some(c1.len() as u64));

        // Bad magic must fail.
        let mut bad = c1.clone();
        bad[0] = b'X';
        assert!(decode_chunk(&bad).is_err());

        // Unsupported version must fail.
        let mut bad_ver = c1.clone();
        bad_ver[8] = 99;
        assert!(decode_chunk(&bad_ver).is_err());
    }

    #[test]
    fn hud_stats_work_independent_of_detailed_capture_and_roundtrip_binary() {
        let _guard = TEST_LOCK.lock().unwrap();
        stop_session(SessionEndReason::Stopped);
        hud_reset();
        set_gpu_capabilities(true, false, Some("MockGPU"));

        hud_record_cpu_frame(
            5,
            16.6,
            4.2,
            1.1,
            1.6,
            1.5,
            RenderingFrameCounts {
                draw_calls: 320,
                indirect_draw_calls: 0,
                triangles: 1_240_000,
                dispatches: 3,
                render_passes: 6,
            },
            true,
        );
        let pending = hud_snapshot();
        assert_eq!(pending.flags & HUD_FLAG_VALID, HUD_FLAG_VALID);
        assert_eq!(pending.flags & HUD_FLAG_GPU_PENDING, HUD_FLAG_GPU_PENDING);
        assert_eq!(pending.flags & HUD_FLAG_DETAILED_ACTIVE, 0);
        assert!(pending.gpu_ms.is_none());

        hud_record_gpu_frame(5, Some(6.75), 6, 6);
        let ready = hud_snapshot();
        assert_eq!(ready.gpu_ms, Some(6.75));
        assert_eq!(ready.gpu_frame_id, 5);
        assert_eq!(ready.triangles, 1_240_000);

        let encoded = ready.encode_binary();
        let decoded = HudFrameStats::decode_binary(&encoded).expect("decode HUD stats");
        assert_eq!(decoded, ready);

        hud_reset();
        let cleared = hud_snapshot();
        assert_eq!(cleared.flags & HUD_FLAG_VALID, 0);
        assert!(cleared.gpu_ms.is_none());
    }
}
