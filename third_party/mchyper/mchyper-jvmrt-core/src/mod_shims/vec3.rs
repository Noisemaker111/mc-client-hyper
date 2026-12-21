//! Shims standing in for `Vec3`.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) vec3s: HashMap<i32, (f64, f64, f64)>,
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {


    // ---- Pack #4: Minecraft math/physics/value types ----
    // Vec3: thin x/y/z accessors only. Construction/arithmetic/length lift
    // from real server-mojang.jar bytecode via PlatformClassIndex; shim-made
    // instances read the state map, real-bytecode instances read heap fields.
    for (method, axis) in [("x", 0_usize), ("y", 1), ("z", 2)] {
        reg(loader, state, count, "net/minecraft/world/phys/Vec3", method, "()D", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let mapped = lock(state).vec3.vec3s.get(&handle.0).copied();
            let value = match mapped {
                Some(v) => [v.0, v.1, v.2][axis],
                None => rt.heap.get_field(handle, axis).ok().and_then(|v| v.as_f64()).unwrap_or(0.0),
            };
            Ok(Some(JValue::F64(value)))
        });
    }
}
