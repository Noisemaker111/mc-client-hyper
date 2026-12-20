// Refresh only the shared world-free Java dispatch files. Builds use the checked-in mirror.
import { dirname, resolve } from "node:path";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";

const pin = "5ae2867f5d8ea848d1073a50a7e477953bf2f679";
const root = resolve(import.meta.dir, "../..");
const server = resolve(Bun.argv.slice(2).find(arg => arg !== "--check") ?? resolve(root, "../mc-hyper"));
const files = [
  "tools/parity/compare.rs",
  "mchyper-aot/src/cranelift_jit.rs",
  "mchyper-aot/src/real_mod_aot.rs",
  "mchyper-ir/src/classfile.rs",
  "mchyper-jvmrt/src/block_fields_1_21_1.tsv",
  "mchyper-jvmrt/src/block_hierarchy_1_21_1.tsv",
  "mchyper-jvmrt/src/block_settings_1_21_1.tsv",
  "mchyper-jvmrt/src/builtin_entries_1_21_1.tsv",
  "mchyper-jvmrt/src/builtin_registries_1_21_1.tsv",
  "mchyper-jvmrt/src/classloader.rs",
  "mchyper-jvmrt/src/component_fields_1_21_1.tsv",
  "mchyper-jvmrt/src/creative_tabs_1_21_1.tsv",
  "mchyper-jvmrt/src/heap.rs",
  "mchyper-jvmrt/src/intermediary.rs",
  "mchyper-jvmrt/src/item_fields_1_21_1.txt",
  "mchyper-jvmrt/src/mc_thunks.rs",
  "mchyper-jvmrt/src/mod_shims.rs",
  "mchyper-jvmrt/src/mod_shims/block_entity_level.rs",
  "mchyper-jvmrt/src/mod_shims/block_entity_save.rs",
  "mchyper-jvmrt/src/mod_shims/block_properties.rs",
  "mchyper-jvmrt/src/mod_shims/block_properties/stock_settings.rs",
  "mchyper-jvmrt/src/mod_shims/class_initialization.rs",
  "mchyper-jvmrt/src/mod_shims/class_loading.rs",
  "mchyper-jvmrt/src/mod_shims/class_loading/modules.rs",
  "mchyper-jvmrt/src/mod_shims/class_loading/modules/tests.rs",
  "mchyper-jvmrt/src/mod_shims/class_loading/resources.rs",
  "mchyper-jvmrt/src/mod_shims/class_loading/value_map.rs",
  "mchyper-jvmrt/src/mod_shims/class_modifiers.rs",
  "mchyper-jvmrt/src/mod_shims/codec_providers.rs",
  "mchyper-jvmrt/src/mod_shims/codec_providers/tests.rs",
  "mchyper-jvmrt/src/mod_shims/component_formatting.rs",
  "mchyper-jvmrt/src/mod_shims/constant_pool.rs",
  "mchyper-jvmrt/src/mod_shims/data_component_type.rs",
  "mchyper-jvmrt/src/mod_shims/deferred_helpers.rs",
  "mchyper-jvmrt/src/mod_shims/directories.rs",
  "mchyper-jvmrt/src/mod_shims/directories/channels.rs",
  "mchyper-jvmrt/src/mod_shims/directories/legacy.rs",
  "mchyper-jvmrt/src/mod_shims/directories/tests.rs",
  "mchyper-jvmrt/src/mod_shims/directories/tests/backed.rs",
  "mchyper-jvmrt/src/mod_shims/directories/tests/comparison.rs",
  "mchyper-jvmrt/src/mod_shims/field_handles.rs",
  "mchyper-jvmrt/src/mod_shims/heap_buffer.rs",
  "mchyper-jvmrt/src/mod_shims/id_resolver.rs",
  "mchyper-jvmrt/src/mod_shims/item_stack_set.rs",
  "mchyper-jvmrt/src/mod_shims/java_logging.rs",
  "mchyper-jvmrt/src/mod_shims/location_methods.rs",
  "mchyper-jvmrt/src/mod_shims/logger_identity.rs",
  "mchyper-jvmrt/src/mod_shims/logging_markers.rs",
  "mchyper-jvmrt/src/mod_shims/mod_metadata.rs",
  "mchyper-jvmrt/src/mod_shims/netty_maps.rs",
  "mchyper-jvmrt/src/mod_shims/object_equality.rs",
  "mchyper-jvmrt/src/mod_shims/path_operations.rs",
  "mchyper-jvmrt/src/mod_shims/path_operations/comparison.rs",
  "mchyper-jvmrt/src/mod_shims/payload_type.rs",
  "mchyper-jvmrt/src/mod_shims/platform_properties.rs",
  "mchyper-jvmrt/src/mod_shims/preview_tests.rs",
  "mchyper-jvmrt/src/mod_shims/public_fields.rs",
  "mchyper-jvmrt/src/mod_shims/reflected_factory.rs",
  "mchyper-jvmrt/src/mod_shims/reflected_factory/constructors.rs",
  "mchyper-jvmrt/src/mod_shims/reflected_fields.rs",
  "mchyper-jvmrt/src/mod_shims/reflected_fields/access.rs",
  "mchyper-jvmrt/src/mod_shims/reflected_fields/annotations.rs",
  "mchyper-jvmrt/src/mod_shims/reflected_fields/comparison.rs",
  "mchyper-jvmrt/src/mod_shims/registry_codecs.rs",
  "mchyper-jvmrt/src/mod_shims/registry_holders.rs",
  "mchyper-jvmrt/src/mod_shims/registry_set_builder.rs",
  "mchyper-jvmrt/src/mod_shims/service_loader.rs",
  "mchyper-jvmrt/src/mod_shims/sound_events.rs",
  "mchyper-jvmrt/src/mod_shims/stack_walker.rs",
  "mchyper-jvmrt/src/mod_shims/state_properties.rs",
  "mchyper-jvmrt/src/mod_shims/string_construction.rs",
  "mchyper-jvmrt/src/mod_shims/system_streams.rs",
  "mchyper-jvmrt/src/mod_shims/thread_groups.rs",
  "mchyper-jvmrt/src/mod_shims/thread_groups/tests.rs",
  "mchyper-jvmrt/src/mod_shims/voxel_shapes.rs",
  "mchyper-jvmrt/src/platform_loader.rs",
  "mchyper-jvmrt/src/property_aliases_1_21_1.tsv",
  "mchyper-jvmrt/src/property_fields_1_21_1.tsv",
  "mchyper-jvmrt/src/registry_keys_1_21_1.tsv",
  "mchyper-jvmrt/src/sound_fields_1_21_1.tsv",
  "mchyper-jvmrt/src/tag_fields_1_21_1.tsv",
  "mchyper-server/src/mod_be_ticker/names.rs",
];
const updates = files.map(path => {
  const source = path.startsWith("tools/") ? path : "crates/" + path;
  const src = Bun.spawnSync(["git", "show", pin + ":" + source], { cwd: server });
  if (!src.success) throw Error(src.stderr.toString());
  const dest = path === "mchyper-server/src/mod_be_ticker/names.rs"
    ? resolve(root, "crates/horizon-mmt-runtime/src/names.rs")
    : resolve(root, "third_party/mchyper", path.replace("tools/parity/", "").replace("mchyper-jvmrt/", "mchyper-jvmrt-core/"));
  const code = src.stdout.toString()
    .replaceAll("mchyper_jvmrt::", "mchyper_jvmrt_core::")
    .replaceAll("mchyper_mmt::sha256_hex", "horizon_mmt::sha256::sha256_hex");
  return { dest, code };
});
for (const { dest, code } of updates) {
  if (existsSync(dest) && readFileSync(dest, "utf8").replaceAll("\r\n", "\n") === code) continue;
  if (Bun.argv.includes("--check")) throw Error("Dispatch mirror differs at " + dest);
  mkdirSync(dirname(dest), { recursive: true });
  writeFileSync(dest, code);
}
