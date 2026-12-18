//! Proof for the BlockEntity/Entity renderer command bridge (Wave 3-2):
//! PoseStack math, VertexConsumer assembly, MultiBufferSource flushing into
//! `RenderFramePlan`, registry dispatch with camera-relative + partial-tick
//! interpolation, and a live ATM10 jar census (skipped where absent).

use horizon_mmt_render::ber_entity::*;
use horizon_mmt_render::{HandPassCmd, RenderFramePlan, RenderTypeKind, WorldPassCmd};

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-5
}
fn close3(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| close(*x, y))
}

#[test]
fn pose_stack_push_pop_translate_scale_and_quat() {
    let mut poses = PoseStack::new();
    assert_eq!(poses.depth(), 1);
    assert!(close3(poses.transform_position([1.0, 2.0, 3.0]), [1.0, 2.0, 3.0]));
    assert!(!poses.pop_pose(), "depth-1 pop is a guarded no-op");

    poses.push_pose();
    poses.translate(10.0, 0.0, 0.0);
    poses.scale(2.0, 2.0, 2.0);
    // local: scale applied inside the translation frame
    assert!(close3(poses.transform_position([1.0, 1.0, 1.0]), [12.0, 2.0, 2.0]), "{:?}", poses.last());
    assert!(close3(poses.translation(), [10.0, 0.0, 0.0]));

    poses.push_pose();
    // 90deg about Y: [x,y,z] -> [z, y, -x]
    let s = std::f32::consts::FRAC_1_SQRT_2;
    poses.mul_pose_quat([0.0, s, 0.0, s]);
    assert!(close3(poses.transform_normal([1.0, 0.0, 0.0]), [0.0, 0.0, -1.0]));
    assert!(close3(poses.transform_position([1.0, 0.0, 0.0]), [10.0, 0.0, -2.0]));

    assert!(poses.pop_pose());
    assert!(close3(poses.transform_position([1.0, 1.0, 1.0]), [12.0, 2.0, 2.0]));
    assert!(poses.pop_pose());
    assert_eq!(poses.depth(), 1);
    // zero quat is identity, never NaN
    poses.mul_pose_quat([0.0, 0.0, 0.0, 0.0]);
    assert!(close3(poses.transform_position([4.0, 5.0, 6.0]), [4.0, 5.0, 6.0]));
}

#[test]
fn vertex_consumer_assembles_quads_and_triangles_through_pose() {
    let mut poses = PoseStack::new();
    poses.translate(100.0, 64.0, 0.0);
    let mut consumer = VertexConsumer::new(&poses, RenderTypeKind::EntityCutout, "synth:block/pipe", [0, 64, 0]);
    let v = |pos: [f32; 3], uv: [f32; 2]| VertexSpec::new(pos, uv).with_normal([0.0, 0.0, 1.0]);
    consumer
        .vertex_spec(v([0.0, 0.0, 0.0], [0.0, 0.0]))
        .vertex([1.0, 0.0, 0.0], [1.0, 0.0], 0xFFFF_0000, [0.0, 0.0, 1.0], 0x00F0_00F0)
        .vertex_spec(v([1.0, 1.0, 0.0], [1.0, 1.0]))
        .vertex_spec(v([0.0, 1.0, 0.0], [0.0, 1.0]));
    assert_eq!(consumer.quad_count(), 1);
    assert_eq!(consumer.pending_count(), 0);
    let quad = &consumer.quads()[0];
    assert!(close3(quad.vertices[0].pos, [100.0, 64.0, 0.0]));
    assert!(close3(quad.vertices[2].pos, [101.0, 65.0, 0.0]));
    assert_eq!(quad.vertices[1].color_argb, 0xFFFF_0000);
    assert_eq!(quad.vertices[1].lightmap_uv, 0x00F0_00F0);
    assert_eq!(quad.render_type, RenderTypeKind::EntityCutout);
    assert_eq!(quad.model_id, "synth:block/pipe");

    // triangle repeats the last vertex; partial quad drops on finish
    consumer.triangle(v([0.0, 0.0, 0.0], [0.0, 0.0]), v([1.0, 0.0, 0.0], [1.0, 0.0]), v([0.0, 1.0, 0.0], [0.0, 1.0]));
    assert_eq!(consumer.quad_count(), 2);
    assert_eq!(consumer.quads()[1].vertices[3].pos, consumer.quads()[1].vertices[2].pos);
    consumer.vertex_spec(v([9.0, 9.0, 9.0], [0.0, 0.0]));
    assert_eq!(consumer.finish(), 1, "one incomplete vertex discarded");
    assert_eq!(consumer.take_quads().len(), 2);
    assert_eq!(consumer.quad_count(), 0);
}

#[test]
fn multi_buffer_source_groups_by_render_type_and_flushes_world_hand_and_glint() {
    let mut plan = RenderFramePlan::new(7);
    let mut buffers = MultiBufferSource::new();
    let poses = PoseStack::new();
    let quad = |b: &mut MultiBufferSource, kind: RenderTypeKind, poses: &PoseStack| {
        b.get_buffer(kind, poses, "synth:m", [1, 2, 3])
            .quad(
                VertexSpec::new([0.0, 0.0, 0.0], [0.0, 0.0]),
                VertexSpec::new([1.0, 0.0, 0.0], [1.0, 0.0]),
                VertexSpec::new([1.0, 1.0, 0.0], [1.0, 1.0]),
                VertexSpec::new([0.0, 1.0, 0.0], [0.0, 1.0]),
            );
    };
    quad(&mut buffers, RenderTypeKind::Solid, &poses);
    quad(&mut buffers, RenderTypeKind::EntityCutout, &poses);
    quad(&mut buffers, RenderTypeKind::glint(), &poses);
    assert_eq!(buffers.quad_count(), 3);
    assert_eq!(buffers.render_types().len(), 3);
    assert!(RenderTypeKind::glint().is_glint());

    let flushed = buffers.flush_world(&mut plan);
    assert_eq!(flushed, 3);
    assert_eq!(plan.world_pass.len(), 3);
    assert!(plan.world_pass.iter().all(|c| matches!(c, WorldPassCmd::BakedQuad(_))));
    assert!(buffers.is_empty());

    // hand flush groups per render type
    quad(&mut buffers, RenderTypeKind::Translucent, &poses);
    quad(&mut buffers, RenderTypeKind::Translucent, &poses);
    quad(&mut buffers, RenderTypeKind::CutoutMipped, &poses);
    assert_eq!(buffers.flush_hand(&mut plan), 3);
    assert_eq!(plan.hand_pass.len(), 2);
    assert!(plan.hand_pass.iter().any(|c| matches!(c, HandPassCmd::CustomHandQuads { render_type: RenderTypeKind::Translucent, quads } if quads.len() == 2)));
    assert_eq!(plan.total_quads(), 6);
}

fn emitting_renderer(kind: RenderTypeKind) -> impl Fn(&EntityRenderContext, &mut PoseStack, &mut MultiBufferSource) {
    move |ctx, poses, buffers| {
        assert!(ctx.camera_relative_pos().iter().all(|v| v.is_finite()));
        poses.push_pose();
        poses.translate(0.0, ctx.interpolated_yaw_deg() * 0.0, 0.0);
        buffers
            .get_buffer(kind.clone(), poses, &ctx.entity_type, [0, 0, 0])
            .quad(
                VertexSpec::new([0.0, 0.0, 0.0], [0.0, 0.0]),
                VertexSpec::new([1.0, 0.0, 0.0], [1.0, 0.0]),
                VertexSpec::new([1.0, 1.0, 0.0], [1.0, 1.0]),
                VertexSpec::new([0.0, 1.0, 0.0], [0.0, 1.0]),
            );
        poses.pop_pose();
    }
}

#[test]
fn registries_dispatch_camera_relative_with_partial_tick_interpolation() {
    let mut entities = EntityRenderRegistry::new();
    entities.register_fn("synth:drone", emitting_renderer(RenderTypeKind::EntityCutout));
    let mut blocks = BlockEntityRenderRegistry::new();
    blocks.register_fn("synth:pipe", |ctx, poses, buffers| {
        assert!(close3(ctx.camera_relative_pos(), [10.0, 0.0, 8.0]));
        buffers
            .get_buffer(RenderTypeKind::Cutout, poses, "synth:block/pipe", ctx.block_pos)
            .quad(
                VertexSpec::new([0.0, 0.0, 0.0], [0.0, 0.0]),
                VertexSpec::new([1.0, 0.0, 0.0], [1.0, 0.0]),
                VertexSpec::new([1.0, 1.0, 0.0], [1.0, 1.0]),
                VertexSpec::new([0.0, 1.0, 0.0], [0.0, 1.0]),
            );
    });
    assert_eq!(entities.types(), ["synth:drone"]);
    assert!(blocks.contains("synth:pipe"));
    assert!(!blocks.contains("synth:absent"));

    // interpolation helpers
    assert_eq!(interpolate(0.0, 10.0, 0.5), 5.0);
    assert_eq!(interpolate(0.0, 10.0, 2.0), 10.0, "partial tick clamped");
    assert_eq!(interpolate_yaw_deg(350.0, 10.0, 0.5), 360.0, "shortest arc wraps");
    assert_eq!(interpolate_yaw_deg(10.0, 350.0, 0.5), 0.0);

    let mut plan = RenderFramePlan::new(1);
    let camera = [100.0, 64.0, -50.0];
    let flushed_e = entities.render_all(
        &[
            EntityInstance {
                entity_type: "synth:drone".into(),
                entity_id: 42,
                prev_pos: [100.0, 64.0, -50.0],
                pos: [102.0, 64.0, -48.0],
                prev_yaw_deg: 350.0,
                yaw_deg: 10.0,
                packed_light: 0x00F0_00F0,
            },
            EntityInstance {
                entity_type: "synth:unregistered".into(),
                entity_id: 43,
                prev_pos: [0.0, 0.0, 0.0],
                pos: [0.0, 0.0, 0.0],
                prev_yaw_deg: 0.0,
                yaw_deg: 0.0,
                packed_light: 0,
            },
        ],
        camera,
        0.5,
        &mut plan,
    );
    assert_eq!(flushed_e, 1);
    let WorldPassCmd::EntityDraw { entity_id, pose, quads, .. } = &plan.world_pass[0] else {
        panic!("expected EntityDraw, got {:?}", plan.world_pass[0]);
    };
    assert_eq!(*entity_id, 42);
    // interpolated (101,64,-49) - camera (100,64,-50) = (1,0,1) pose origin
    assert!(close3([pose[3][0], pose[3][1], pose[3][2]], [1.0, 0.0, 1.0]));
    // first quad vertex is at pose origin + local (0,0,0)
    assert!(close3(quads[0].vertices[0].pos, [1.0, 0.0, 1.0]));

    let flushed_b = blocks.render_all(
        &[BlockEntityInstance {
            block_entity_type: "synth:pipe".into(),
            block_pos: [110, 64, -42],
            packed_light: 0x00E0_00E0,
            packed_overlay: 7,
        }],
        camera,
        0.25,
        &mut plan,
    );
    assert_eq!(flushed_b, 1);
    assert!(plan.world_pass.iter().any(|c| matches!(
        c,
        WorldPassCmd::BlockEntityDraw { block_entity_type, pose, .. }
            if block_entity_type == "synth:pipe" && close3([pose[3][0], pose[3][1], pose[3][2]], [10.0, 0.0, 8.0])
    )));
    assert!(plan.needs.entity_spans && plan.needs.world_depth);
}

#[test]
fn live_atm10_jar_census_drives_registry_dispatch() {
    let mods_dir = std::env::var_os("HORIZON_MMT_ATM10_MODS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(
                r"C:\Users\you\curseforge\minecraft\Instances\All the Mods 10 - ATM10\mods",
            )
        });
    if !mods_dir.is_dir() {
        eprintln!("ATM10 mods dir absent under {} — skipping live census", mods_dir.display());
        return;
    }
    let mut stems: Vec<String> = std::fs::read_dir(&mods_dir)
        .expect("read ATM10 mods dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.to_lowercase().ends_with(".jar"))
        .map(|n| n.trim_end_matches(".jar").to_string())
        .collect();
    stems.sort();
    assert!(stems.len() > 100, "ATM10 census: {} jars", stems.len());

    // One registered renderer whose type id is each jar stem: proves the
    // registry scales to the real pack size and flushes into a real plan.
    // (This crate may not gain a zip dependency, so census is by jar names;
    // jar-content extraction lives in horizon-mmt-assets' live proof.)
    let mut registry = BlockEntityRenderRegistry::new();
    for stem in &stems {
        registry.register_fn(stem.clone(), |_ctx, poses, buffers| {
            buffers
                .get_buffer(RenderTypeKind::EntityCutout, poses, "atm10:probe", [0, 0, 0])
                .quad(
                    VertexSpec::new([0.0, 0.0, 0.0], [0.0, 0.0]),
                    VertexSpec::new([1.0, 0.0, 0.0], [1.0, 0.0]),
                    VertexSpec::new([1.0, 1.0, 0.0], [1.0, 1.0]),
                    VertexSpec::new([0.0, 1.0, 0.0], [0.0, 1.0]),
                );
        });
    }
    assert_eq!(registry.len(), stems.len());
    let instances: Vec<BlockEntityInstance> = stems
        .iter()
        .map(|s| BlockEntityInstance {
            block_entity_type: s.clone(),
            block_pos: [0, 64, 0],
            packed_light: 0x00F0_00F0,
            packed_overlay: 0,
        })
        .collect();
    let mut plan = RenderFramePlan::new(1);
    let flushed = registry.render_all(&instances, [0.0, 64.0, 0.0], 0.0, &mut plan);
    assert_eq!(flushed, stems.len());
    assert_eq!(plan.total_quads(), stems.len());
    eprintln!("ATM10 census: {} jars dispatched, {} quads", stems.len(), plan.total_quads());
}
