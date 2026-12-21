//! Shims standing in for `Direction`.

use super::*;
use crate::mod_shims::block_pos::alloc_block_pos;
use crate::mod_shims::boxed_numbers::boolean_constant;
use crate::mod_shims::components::alloc_chat_formatting;
use crate::mod_shims::data_component_type::alloc_data_component;
use crate::mod_shims::item_stack::{air_item, empty_item_stack};
use crate::mod_shims::registries::{builtin_registry, stock_blocks};
use crate::mod_shims::resource_location::{alloc_location, alloc_resource_key, parse_location, tag_key, tag_registry};

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) directions: HashMap<i32, (String, i32, i32, i32, i32)>,
}

pub(super) const DIRECTIONS: [(&str, i32, i32, i32, i32, &str); 6] = [
    ("down", 0, -1, 0, 0, "up"),
    ("up", 0, 1, 0, 1, "down"),
    ("north", 0, 0, -1, 2, "south"),
    ("south", 0, 0, 1, 3, "north"),
    ("west", -1, 0, 0, 4, "east"),
    ("east", 1, 0, 0, 5, "west"),
];

pub(super) fn alloc_direction(rt: &mut McRuntime, state: &mut ShimState, name: &str) -> JValue {
    let entry = DIRECTIONS
        .iter()
        .find(|entry| entry.0 == name)
        .copied()
        .unwrap_or(DIRECTIONS[2]);
    let handle = rt.heap.alloc_instance(SHIM_CLASS_DIRECTION, 2);
    let label = rt.heap.alloc_string(entry.0.to_owned());
    mirror_field(rt, handle, 1, JValue::Ref(label));
    state
        .direction.directions
        .insert(handle.0, (entry.0.to_owned(), entry.1, entry.2, entry.3, entry.4));
    mirror_field(rt, handle, 0, JValue::I32(entry.4));
    JValue::Ref(handle)
}

pub(super) fn direction_of(state: &ShimState, handle: ObjHandle) -> Option<(String, i32, i32, i32, i32)> {
    state.direction.directions.get(&handle.0).cloned()
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    // EnumProperty calls StringRepresentable through an interface. External
    // direction constants keep a stable name alongside the numeric id.
    for method in ["getName", "getSerializedName"] {
        reg(loader, state, count, "net/minecraft/core/Direction", method, "()Ljava/lang/String;", |_, rt, args| {
            let direction = recv_handle(args)?;
            let label = rt.heap.get_field(direction, 1)
                .map_err(|err| format!("missing direction name: {err:?}"))?;
            Ok(Some(label))
        });
    }
    loader.restrict_shim_receiver("net/minecraft/core/Direction", &["getName", "getSerializedName"], SHIM_CLASS_DIRECTION);

    // ---- Shim Pack #2: external static fields ----
    {
        let dir_desc = "Lnet/minecraft/core/Direction;";
        for (upper, lower) in [("DOWN", "down"), ("UP", "up"), ("NORTH", "north"), ("SOUTH", "south"), ("WEST", "west"), ("EAST", "east")] {
            let captured = state.clone();
            let lower_owned = lower.to_owned();
            loader.register_static_field_factory(
                "net/minecraft/core/Direction",
                upper,
                dir_desc,
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    alloc_direction(rt, &mut st, &lower_owned)
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/minecraft/core/BlockPos",
            "ZERO",
            "Lnet/minecraft/core/BlockPos;",
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                JValue::Ref(alloc_block_pos(rt, &mut st, (0, 0, 0)))
            }),
        );
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/minecraft/world/item/ItemStack",
            "EMPTY",
            "Lnet/minecraft/world/item/ItemStack;",
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                empty_item_stack(rt, &mut st)
            }),
        );
        for (name, truth) in [("TRUE", 1), ("FALSE", 0)] {
            let captured = state.clone();
            loader.register_static_field_factory(
                "java/lang/Boolean",
                name,
                "Ljava/lang/Boolean;",
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    boolean_constant(rt, &mut st, truth != 0)
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "java/util/Collections",
            "EMPTY_LIST",
            "Ljava/util/List;",
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
                st.collections.lists.insert(handle.0, Vec::new());
                JValue::Ref(handle)
            }),
        );
        loader.register_static_field("java/lang/Integer", "MAX_VALUE", "I", JValue::I32(i32::MAX));
        loader.register_static_field("java/lang/Integer", "MIN_VALUE", "I", JValue::I32(i32::MIN));
        loader.register_static_field("java/lang/Long", "MAX_VALUE", "J", JValue::I64(i64::MAX));
        loader.register_static_field("java/lang/Long", "MIN_VALUE", "J", JValue::I64(i64::MIN));
        for row in include_str!("../builtin_registries_1_21_1.tsv").lines() {
            let (field, rest) = row.split_once('\t').expect("registry field");
            let (descriptor, id) = rest.split_once('\t').expect("registry type");
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/core/registries/BuiltInRegistries", field, descriptor,
                Arc::new(move |rt| builtin_registry(rt, &mut lock(&captured), id)),
            );
        }
        for row in include_str!("../creative_tabs_1_21_1.tsv").lines() {
            let (field, rest) = row.split_once('\t').expect("tab field");
            let (descriptor, id) = rest.split_once('\t').expect("tab type");
            let (ns, path) = id.split_once(':').expect("tab location");
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/world/item/CreativeModeTabs", field, descriptor,
                Arc::new(move |rt| alloc_resource_key(rt, &mut lock(&captured),
                    "minecraft:creative_mode_tab".to_owned(), ns.to_owned(), path.to_owned())),
            );
        }
        // Field names do not determine paths (e.g. BIOME is worldgen/biome).
        // Verify the complete table against bootstrapped stock Java in StackFixture.
        for row in include_str!("../registry_keys_1_21_1.tsv").lines() {
            let (field_name, rest) = row.split_once('\t').expect("registry field");
            let (registry, id) = rest.split_once('\t').expect("registry id");
            let (namespace, path) = id.split_once(':').expect("namespaced key");
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/core/registries/Registries",
                field_name,
                "Lnet/minecraft/resources/ResourceKey;",
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    alloc_resource_key(
                        rt,
                        &mut st,
                        registry.to_owned(),
                        namespace.to_owned(),
                        path.to_owned(),
                    )
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/minecraft/world/level/Level",
            "OVERWORLD",
            "Lnet/minecraft/resources/ResourceKey;",
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                alloc_resource_key(
                    rt,
                    &mut st,
                    "minecraft:dimension".to_owned(),
                    "minecraft".to_owned(),
                    "overworld".to_owned(),
                )
            }),
        );
        for name in [
            "BLACK",
            "DARK_BLUE",
            "DARK_GREEN",
            "DARK_AQUA",
            "DARK_RED",
            "DARK_PURPLE",
            "GOLD",
            "GRAY",
            "DARK_GRAY",
            "BLUE",
            "GREEN",
            "AQUA",
            "RED",
            "LIGHT_PURPLE",
            "YELLOW",
            "WHITE",
            "RESET",
        ] {
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/ChatFormatting",
                name,
                "Lnet/minecraft/ChatFormatting;",
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    alloc_chat_formatting(rt, &mut st, name)
                }),
            );
        }
        const COMPONENTS:&str = "net/minecraft/core/component/DataComponents";
        loader.require_exact_fields(COMPONENTS);
        for row in include_str!("../component_fields_1_21_1.tsv").lines() {
            let (field, rest) = row.split_once('\t').expect("component field");
            let (descriptor,id) = rest.split_once('\t').expect("component registry key");
            let captured = state.clone();
            loader.register_static_field_factory(COMPONENTS, field, descriptor, Arc::new(move |rt| {
                alloc_data_component(rt, &mut lock(&captured), id)
            }));
        }
        // MMT observes the canonical registry and location after stock bootstrap.
        for row in include_str!("../tag_fields_1_21_1.tsv").lines() {
            let (owner, rest) = row.split_once('\t').expect("tag owner");
            let (field, rest) = rest.split_once('\t').expect("tag field");
            let (registry, id) = rest.split_once('\t').expect("tag registry");
            loader.require_exact_fields(owner);
            let captured = state.clone();
            loader.register_static_field_factory(owner, field, "Lnet/minecraft/tags/TagKey;", Arc::new(move |rt| {
                let mut st = lock(&captured);
                let registry = tag_registry(rt, &mut st, registry);
                let (ns, path) = parse_location(id);
                let location = alloc_location(rt, &mut st, ns, path).as_ref().unwrap();
                tag_key(rt, &mut st, registry, location).expect("stock tag identity")
            }));
        }
        // Loader-owned tags use their original initializer and game providers.
        // The field and both registry lookup directions share one per-heap identity.
        loader.require_exact_fields("net/minecraft/world/level/block/Blocks");
        for (name, descriptor, id, _) in stock_blocks() {
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/world/level/block/Blocks", name, descriptor,
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    let registry = builtin_registry(rt, &mut st, "minecraft:block").as_ref().unwrap();
                    st.registries.registries[&registry.0].entries[id]
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/minecraft/core/registries/Registries", "ROOT_REGISTRY_NAME",
            "Lnet/minecraft/resources/ResourceLocation;",
            Arc::new(move |rt| alloc_location(rt, &mut lock(&captured), "minecraft".into(), "root".into())),
        );
        // Stock public static final Item identities, checked by StackFixture.
        // The table only supplies identity. Item-specific behavior is separate.
        for name in include_str!("../item_fields_1_21_1.txt").lines() {
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/world/item/Items",
                name,
                "Lnet/minecraft/world/item/Item;",
                Arc::new(move |rt| {
                    if name == "AIR" {
                        return air_item(rt, &mut lock(&captured));
                    }
                    let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_ITEM, 0);
                    lock(&captured).data_component_type.data_components.insert(handle.0, format!("item:{name}"));
                    JValue::Ref(handle)
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/neoforged/neoforge/common/NeoForge",
            "EVENT_BUS",
            "Lnet/neoforged/bus/api/IEventBus;",
            Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(SHIM_CLASS_EVENT_BUS, 0);
                lock(&captured).mod_loading.event_bus_listeners.entry(handle.0).or_default();
                JValue::Ref(handle)
            }),
        );
        let captured = state.clone();
        loader.register_static_field_factory(
            "java/util/stream/Collector$Characteristics",
            "IDENTITY_FINISH",
            "Ljava/util/stream/Collector$Characteristics;",
            Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                lock(&captured).objects.enums.insert(handle.0, ("IDENTITY_FINISH".to_owned(), 0));
                JValue::Ref(handle)
            }),
        );
    }
}
