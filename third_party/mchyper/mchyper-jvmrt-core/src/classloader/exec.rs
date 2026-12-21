use super::*;

impl ModClassLoader {
    pub(super) fn exception_name_of(&self, value: JValue, rt: &McRuntime) -> String {
        let JValue::Ref(handle) = value else {
            return "java/lang/RuntimeException".to_owned();
        };
        if handle.is_null() {
            return "java/lang/NullPointerException".to_owned();
        }
        if let Ok(name) = self.concrete_class_of(handle, rt) {
            return name;
        }
        match rt.heap.class_id_of(handle) {
            Some(SHIM_CLASS_ILLEGAL_ARGUMENT) => "java/lang/IllegalArgumentException".to_owned(),
            Some(SHIM_CLASS_ILLEGAL_STATE) => "java/lang/IllegalStateException".to_owned(),
            Some(SHIM_CLASS_NULL_POINTER) => "java/lang/NullPointerException".to_owned(),
            Some(SHIM_CLASS_RUNTIME) => "java/lang/RuntimeException".to_owned(),
            _ => "java/lang/RuntimeException".to_owned(),
        }
    }

    pub(super) fn exception_matches(
        &self,
        thrown: JValue,
        catch_type: Option<&str>,
        rt: &McRuntime,
    ) -> bool {
        let Some(catch) = catch_type else {
            return true;
        };
        if matches!(catch, "java/lang/Throwable" | "java/lang/Object") {
            return true;
        }
        crate::mod_shims::class_name_is_assignable(self, &self.exception_name_of(thrown, rt), catch)
    }

    pub(super) fn describe_exception(&self, thrown: JValue, rt: &McRuntime) -> String {
        let name = self.exception_name_of(thrown, rt);
        if let JValue::Ref(handle) = thrown
            && let Ok(field) = rt.heap.get_field(handle, 0)
            && let Some(text_handle) = field.as_ref()
            && let Ok(text) = rt.heap.java_string(text_handle)
        {
            return format!("{name}: {text}");
        }
        name
    }

    pub(crate) fn thrown(&self, object: ObjHandle, rt: &McRuntime) -> ClassLoadError {
        let value = JValue::Ref(object);
        ClassLoadError::JavaException {
            object,
            class: self.exception_name_of(value, rt),
            description: self.describe_exception(value, rt),
        }
    }

    pub(crate) fn implicit_exception(&mut self, class: &str, rt: &mut McRuntime) -> ClassLoadError {
        let object = rt.heap.alloc_instance(self.ensure_class_id(class), 1);
        if let Some(filter) = trace_throw()
            && class.contains(filter)
        {
            eprintln!("throw {class} raised in {}", self.caller_class().unwrap_or("<host>"));
        }
        self.thrown(object, rt)
    }

    // Use the *throwing instruction's* PC, including the caller's invoke
    // instruction. The first matching handler receives only the throwable.
    pub(super) fn catch_at(
        &self,
        error: ClassLoadError,
        method: &MethodCode,
        opcode_pc: usize,
        stack: &mut Vec<JValue>,
        rt: &McRuntime,
    ) -> Result<usize, ClassLoadError> {
        let ClassLoadError::JavaException { object, .. } = &error else {
            return Err(error);
        };
        let thrown = JValue::Ref(*object);
        let Some(handler) = method.exception_table.iter().find(|h| {
            usize::from(h.start_pc) <= opcode_pc
                && opcode_pc < usize::from(h.end_pc)
                && self.exception_matches(thrown, h.catch_type.as_deref(), rt)
        }) else {
            return Err(error);
        };
        let target = usize::from(handler.handler_pc);
        if target >= method.code.len() {
            return Err(invalid(format!("exception handler {target} out of range")));
        }
        stack.clear();
        stack.push(thrown);
        Ok(target)
    }

    pub(super) fn clone_array_value(
        &mut self,
        rt: &mut McRuntime,
        handle: ObjHandle,
    ) -> Result<ObjHandle, ClassLoadError> {
        if let Some(class_id) = rt.heap.class_id_of(handle)
            && is_heap_array_class(class_id)
            && let Ok(crate::heap::HeapObject::Instance { fields, .. }) =
                rt.heap.object(handle)
        {
            let fields = fields.clone();
            let new_handle = rt.heap.alloc_instance(class_id, fields.len());
            for (index, value) in fields.into_iter().enumerate() {
                let _ = rt.heap.set_field(new_handle, index, value);
            }
            return Ok(new_handle);
        }
        if let Ok(len) = rt.heap.int_array_len(handle) {
            let new_handle = rt.heap.alloc_int_array(len);
            for index in 0..len {
                if let Ok(value) = rt.heap.int_array_get(handle, index) {
                    let _ = rt.heap.int_array_set(new_handle, index, value);
                }
            }
            return Ok(new_handle);
        }
        Err(invalid(format!("clone on non-array handle {}", handle.0)))
    }

    pub(super) fn alloc_multianewarray(
        &mut self,
        rt: &mut McRuntime,
        dims: &[i32],
    ) -> Result<ObjHandle, ClassLoadError> {
        if dims.is_empty() {
            return Err(invalid("multianewarray with zero dimensions"));
        }
        if dims[0] < 0 {
            return Err(invalid(format!(
                "multianewarray negative dimension {}",
                dims[0]
            )));
        }
        let handle = self.alloc_array(rt, dims[0] as usize, JValue::Null);
        if dims.len() > 1 {
            for index in 0..dims[0] as usize {
                let child = self.alloc_multianewarray(rt, &dims[1..])?;
                self.array_set(rt, handle, index, JValue::Ref(child))?;
            }
        }
        Ok(handle)
    }

    /// Executes one method frame on the operand-stack interpreter with a
    /// strict recursion depth guard so runaway Java recursion fails closed
    /// with `StepLimitExceeded` instead of overflowing the OS stack.
    pub(super) fn execute_method(
        &mut self,
        defining_class: &str,
        method: &MethodCode,
        args_in: &[JValue],
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        const MAX_EXEC_DEPTH: u32 = 96;
        const MAX_TOTAL_EXEC_STEPS: u64 = 5_000_000;
        if self.exec_depth == 0 {
            self.total_exec_steps = 0;
        }
        self.total_exec_steps = self.total_exec_steps.saturating_add(1);
        if self.exec_depth >= MAX_EXEC_DEPTH || self.total_exec_steps >= MAX_TOTAL_EXEC_STEPS {
            if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                eprintln!("method limit depth={} total={} at {defining_class}.{}{}", self.exec_depth, self.total_exec_steps, method.name, method.descriptor);
            }
            return Err(ClassLoadError::StepLimitExceeded);
        }
        self.exec_depth += 1;
        let previous = self.active_owner;
        let parent = std::mem::replace(&mut self.parent_owner, previous);
        self.active_owner = self.class_id_of(defining_class);
        let started = self.method_profile.as_mut().map(|p| {
            p.child_ns.push(0);
            std::time::Instant::now()
        });
        let result = self.execute_method_inner(defining_class, method, args_in, rt);
        if let (Some(started), Some(profile)) = (started, self.method_profile.as_mut()) {
            let inclusive = started.elapsed().as_nanos();
            let children = profile.child_ns.pop().unwrap_or(0);
            if let Some(parent) = profile.child_ns.last_mut() {
                *parent += inclusive;
            }
            let key = format!("{defining_class}.{}{}", method.name, method.descriptor);
            let entry = profile.totals.entry(key).or_default();
            entry.0 += 1;
            entry.1 += inclusive;
            entry.2 += inclusive.saturating_sub(children);
        }
        self.active_owner = previous;
        self.parent_owner = parent;
        self.exec_depth -= 1;
        if matches!(result, Err(ClassLoadError::StepLimitExceeded))
            && std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some()
        {
            eprintln!("unwinding {} {defining_class}.{}{}", self.exec_depth, method.name, method.descriptor);
        }
        if let Err(ClassLoadError::JavaException { class, description, .. }) = &result
            && let Some(filter) = trace_throw()
            && class.contains(filter)
        {
            eprintln!("throw {description} through {defining_class}.{}{}", method.name, method.descriptor);
        }
        if let Err(message) = &result
            && let Ok(filter) = std::env::var("MCHYPER_TRACE_BRIDGE")
            && message.to_string().contains(&filter)
        {
            eprintln!("bridge: {defining_class}.{}{}: {message}", method.name, method.descriptor);
        }
        result
    }

    pub(super) fn execute_method_inner(
        &mut self,
        defining_class: &str,
        method: &MethodCode,
        args_in: &[JValue],
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        if method.code.is_empty() {
            if defining_class == "java/lang/Object"
                && method.name == "clone"
                && method.descriptor == "()Ljava/lang/Object;"
                && let Some(JValue::Ref(handle)) = args_in.first().copied()
            {
                if rt.heap.class_id_of(handle).is_some_and(is_heap_array_class) {
                    let cloned = self.clone_array_value(rt, handle)?;
                    return Ok(Some(JValue::Ref(cloned)));
                }
                if let Ok(crate::heap::HeapObject::Instance { class_id, fields }) =
                    rt.heap.object(handle)
                {
                    let class_id = *class_id;
                    let fields_copy = fields.clone();
                    let cloned = rt.heap.alloc_instance(class_id, fields_copy.len());
                    for (slot, val) in fields_copy.into_iter().enumerate() {
                        let _ = rt.heap.set_field(cloned, slot, val);
                    }
                    return Ok(Some(JValue::Ref(cloned)));
                }
            }
            if let Some(result) =
                self.call_shim(defining_class, &method.name, &method.descriptor, args_in, rt)
            {
                return result;
            }
            return Err(ClassLoadError::MethodNotFound(format!(
                "{defining_class}.{}{}",
                method.name, method.descriptor
            )));
        }
        // Native-first for BOTH static and instance methods.
        // Preferred zero-aliasing path: `prepare_method` clones an
        // `Arc<CompiledNativeFn>` and drops `&mut self.native_executor`
        // BEFORE native machine code executes, so re-entrant
        // `invoke_method` trampolines never alias `&mut NativeMethodExecutor`
        // under LLVM LTO (`noalias`).
        let raw_bytes = self
            .classes
            .get(defining_class)
            .and_then(|class| class.raw_bytes.clone());
        if let Some(raw_bytes) = raw_bytes {
            let uses_prepared = self
                .native_executor
                .as_ref()
                .is_some_and(|exec| exec.supports_prepared());
            if uses_prepared {
                let prepared = self.native_executor.as_deref_mut().and_then(|exec| {
                    exec.prepare_method(
                        defining_class,
                        &raw_bytes,
                        &method.name,
                        &method.descriptor,
                        true,
                    )
                });
                if let Some(call) = prepared {
                    let loader_ptr: *mut ModClassLoader = self;
                    let runtime_ptr: *mut McRuntime = rt;
                    let mut field_ctx = LiveFieldCtx::new(loader_ptr, runtime_ptr, defining_class);
                    let result = call(
                        args_in,
                        Some(std::ptr::from_mut(&mut field_ctx).cast::<()>()),
                    );
                    let recorded_error = field_ctx.error().cloned();
                    drop(field_ctx);
                    if let Some(err) = recorded_error {
                        return Err(err);
                    }
                    return result;
                }
            } else {
                let mut executor_opt = self.native_executor.take();
                if executor_opt.is_some() {
                    let loader_ptr: *mut ModClassLoader = self;
                    let runtime_ptr: *mut McRuntime = rt;
                    let mut field_ctx = LiveFieldCtx::with_executor_slot(
                        loader_ptr,
                        runtime_ptr,
                        defining_class,
                        std::ptr::from_mut(&mut executor_opt),
                    );
                    let result = executor_opt
                        .as_deref_mut()
                        .expect("checked above")
                        .try_execute_method(
                            defining_class,
                            &raw_bytes,
                            &method.name,
                            &method.descriptor,
                            args_in,
                            Some(std::ptr::from_mut(&mut field_ctx).cast::<()>()),
                        );
                    let recorded_error = field_ctx.error().cloned();
                    drop(field_ctx);
                    if executor_opt.is_some() {
                        self.native_executor = executor_opt;
                    }
                    if let Some(err) = recorded_error {
                        return Err(err);
                    }
                    if let Some(result) = result {
                        return result;
                    }
                }
            }
        }
        let (cp, bootstrap_methods) = self
            .classes
            .get(defining_class)
            .map(|class| (Arc::clone(&class.const_pool), Arc::clone(&class.bootstrap_methods)))
            .ok_or_else(|| ClassLoadError::ClassNotFound(defining_class.to_owned()))?;
        let code = Arc::clone(&method.code);
        let frame_desc = method.descriptor.clone();
        let frame_name = method.name.clone();
        let mut locals = bind_locals(
            &method.descriptor,
            args_in,
            usize::from(method.max_locals),
            method.is_static,
        )?;
        let mut stack: Vec<JValue> = Vec::new();
        let mut pc = 0_usize;
        let mut steps: u64 = 0;
        loop {
            const MAX_TOTAL_EXEC_STEPS: u64 = 5_000_000;
            self.total_exec_steps = self.total_exec_steps.saturating_add(1);
            if steps >= STEP_LIMIT || self.total_exec_steps >= MAX_TOTAL_EXEC_STEPS {
                if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                    let fields_dbg = locals
                        .first()
                        .and_then(|v| v.as_ref())
                        .and_then(|h| rt.heap.object(h).ok())
                        .map(|o| format!("{o:?}"))
                        .unwrap_or_default();
                    eprintln!("STEP_LIMIT in {defining_class}.{frame_name}{frame_desc} pc={pc} steps={steps} total_steps={} locals={locals:?} this={fields_dbg}", self.total_exec_steps);
                }
                return Err(ClassLoadError::StepLimitExceeded);
            }
            steps += 1;
            let opcode_pc = pc;
            let op = read_u8(&code, &mut pc)?;
            match op {
                0x00 => {}
                0x01 => stack.push(JValue::Null),
                0x02 => stack.push(JValue::I32(-1)),
                0x03..=0x08 => stack.push(JValue::I32(i32::from(op - 0x03))),
                0x09 => stack.push(JValue::I64(0)),
                0x0A => stack.push(JValue::I64(1)),
                0x0B..=0x0D => stack.push(JValue::F64(f64::from(op - 0x0B))),
                0x0E..=0x0F => stack.push(JValue::F64(f64::from(op - 0x0E))),
                0x10 => {
                    let value = read_u8(&code, &mut pc)? as i8;
                    stack.push(JValue::I32(i32::from(value)));
                }
                0x11 => {
                    let value = read_i16(&code, &mut pc)?;
                    stack.push(JValue::I32(i32::from(value)));
                }
                0x12 => {
                    let index = read_u8(&code, &mut pc)?;
                    stack.push(self.ldc_value(&cp, usize::from(index), rt)?);
                }
                0x13 => {
                    let index = read_u16(&code, &mut pc)?;
                    stack.push(self.ldc_value(&cp, usize::from(index), rt)?);
                }
                0x14 => {
                    let index = read_u16(&code, &mut pc)?;
                    match cp.get(usize::from(index)) {
                        Some(CpEntry::Long(value)) => stack.push(JValue::I64(*value)),
                        Some(CpEntry::Double(value)) => stack.push(JValue::F64(*value)),
                        slot => {
                            return Err(invalid(format!(
                                "ldc2_w index {index} is not wide: {slot:?}"
                            )));
                        }
                    }
                }
                0x15 | 0x16 | 0x17 | 0x19 => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    stack.push(local_get(&locals, index));
                }
                0x18 => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    stack.push(local_get(&locals, index));
                }
                0x1A..=0x2D => {
                    let offset = op - 0x1A;
                    let index = usize::from(offset % 4);
                    stack.push(local_get(&locals, index));
                }
                0x2E..=0x35 => {
                    let index = pop_i32(&mut stack)?;
                    let array = pop(&mut stack)?;
                    let handle = match array {
                        JValue::Ref(handle) => handle,
                        _ => return Err(invalid("array load on non-reference")),
                    };
                    if index < 0 {
                        return Err(invalid(format!("array index {index} out of bounds")));
                    }
                    let value = self.array_get(rt, handle, index as usize)?;
                    stack.push(match op {
                        0x2F => match value {
                            JValue::I32(v) => JValue::I64(i64::from(v)),
                            JValue::F64(v) => JValue::I64(v as i64),
                            other => other,
                        },
                        0x30 | 0x31 => match value {
                            JValue::I32(v) => JValue::F64(f64::from(v)),
                            JValue::I64(v) => JValue::F64(v as f64),
                            other => other,
                        },
                        _ => value,
                    });
                }
                0x36 | 0x37 | 0x38 | 0x3A => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    let value = pop(&mut stack)?;
                    local_set(&mut locals, index, value);
                }
                0x39 => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    let value = pop(&mut stack)?;
                    local_set(&mut locals, index, value);
                }
                0x3B..=0x4E => {
                    let offset = op - 0x3B;
                    let index = usize::from(offset % 4);
                    let value = pop(&mut stack)?;
                    local_set(&mut locals, index, value);
                }
                0x4F..=0x56 => {
                    let value = pop(&mut stack)?;
                    let index = pop_i32(&mut stack)?;
                    let array = pop(&mut stack)?;
                    let handle = match array {
                        JValue::Ref(handle) => handle,
                        _ => return Err(invalid("array store on non-reference")),
                    };
                    if index < 0 {
                        return Err(invalid(format!("array index {index} out of bounds")));
                    }
                    self.array_set(rt, handle, index as usize, value)?;
                }
                0x57 => {
                    pop(&mut stack)?;
                }
                0x58 => {
                    let top = pop(&mut stack)?;
                    if !matches!(top, JValue::I64(_) | JValue::F64(_)) {
                        pop(&mut stack)?;
                    }
                }
                0x59 => {
                    let value = *stack.last().ok_or(ClassLoadError::StackUnderflow)?;
                    stack.push(value);
                }
                0x5A => {
                    let top = *stack.last().ok_or(ClassLoadError::StackUnderflow)?;
                    let second = *stack
                        .get(stack.len().wrapping_sub(2))
                        .ok_or(ClassLoadError::StackUnderflow)?;
                    stack.pop();
                    stack.pop();
                    stack.push(top);
                    stack.push(second);
                    stack.push(top);
                }
                0x5B => {
                    if stack.len() < 3 {
                        return Err(ClassLoadError::StackUnderflow);
                    }
                    let v3 = pop(&mut stack)?;
                    let v2 = pop(&mut stack)?;
                    let v1 = pop(&mut stack)?;
                    stack.push(v3);
                    stack.push(v1);
                    stack.push(v2);
                    stack.push(v3);
                }
                0x5C => {
                    if stack.is_empty() {
                        return Err(ClassLoadError::StackUnderflow);
                    }
                    let top = *stack.last().ok_or(ClassLoadError::StackUnderflow)?;
                    if matches!(top, JValue::I64(_) | JValue::F64(_)) {
                        stack.push(top);
                    } else {
                        let second = *stack
                            .get(stack.len().wrapping_sub(2))
                            .ok_or(ClassLoadError::StackUnderflow)?;
                        stack.push(second);
                        stack.push(top);
                    }
                }
                0x5D => {
                    let top = pop(&mut stack)?;
                    match top {
                        JValue::I64(_) => {
                            let receiver = pop_dup_narrow(&mut stack)?;
                            stack.extend([top, receiver, top]);
                        }
                        JValue::F64(_) => return Err(invalid("dup2_x1 needs the JVM width of a floating operand")),
                        _ => {
                            let second = pop_dup_narrow(&mut stack)?;
                            let third = pop_dup_narrow(&mut stack)?;
                            stack.extend([second, top, third, second, top]);
                        }
                    }
                }
                0x5F => {
                    if stack.len() < 2 {
                        return Err(ClassLoadError::StackUnderflow);
                    }
                    let top = stack.len() - 1;
                    stack.swap(top, top - 1);
                }
                0x60..=0x73 => {
                    if let Err(error) = self.exec_arith(op, &mut stack, rt) {
                        pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?;
                    }
                }
                0x74 => {
                    let value = pop_i32(&mut stack)?;
                    stack.push(JValue::I32(value.wrapping_neg()));
                }
                0x75 => {
                    let value = pop_i64(&mut stack)?;
                    stack.push(JValue::I64(value.wrapping_neg()));
                }
                0x76 | 0x77 => {
                    self.exec_arith(op, &mut stack, rt)?;
                }
                0x78..=0x83 => {
                    self.exec_bitwise(op, &mut stack)?;
                }
                0x85..=0x93 => {
                    exec_conversion(op, &mut stack)?;
                }
                0x94..=0x98 => {
                    exec_compare(op, &mut stack)?;
                }
                0x84 => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    let delta = read_u8(&code, &mut pc)? as i8;
                    let current = local_get(&locals, index).as_i32().unwrap_or(0);
                    local_set(
                        &mut locals,
                        index,
                        JValue::I32(current.wrapping_add(i32::from(delta))),
                    );
                }
                0x99..=0xA4 => {
                    let offset = read_branch(&code, &mut pc, opcode_pc)?;
                    let taken = match op {
                        0x99 => pop_i32(&mut stack)? == 0,
                        0x9A => pop_i32(&mut stack)? != 0,
                        0x9B => pop_i32(&mut stack)? < 0,
                        0x9C => pop_i32(&mut stack)? >= 0,
                        0x9D => pop_i32(&mut stack)? > 0,
                        0x9E => pop_i32(&mut stack)? <= 0,
                        _ => {
                            let rhs = pop_i32(&mut stack)?;
                            let lhs = pop_i32(&mut stack)?;
                            match op {
                                0x9F => lhs == rhs,
                                0xA0 => lhs != rhs,
                                0xA1 => lhs < rhs,
                                0xA2 => lhs >= rhs,
                                0xA3 => lhs > rhs,
                                _ => lhs <= rhs,
                            }
                        }
                    };
                    if taken {
                        pc = branch_target(&code, opcode_pc, offset)?;
                    }
                }
                0xA5 | 0xA6 => {
                    let offset = read_branch(&code, &mut pc, opcode_pc)?;
                    let rhs = pop(&mut stack)?;
                    let lhs = pop(&mut stack)?;
                    let equal = values_equal(lhs, rhs);
                    pc = if (op == 0xA5) == equal {
                        branch_target(&code, opcode_pc, offset)?
                    } else {
                        pc
                    };
                }
                0xA7 => {
                    let offset = read_branch(&code, &mut pc, opcode_pc)?;
                    pc = branch_target(&code, opcode_pc, offset)?;
                }
                0xAA => {
                    let padding = (4 - ((opcode_pc + 1) % 4)) % 4;
                    for _ in 0..padding {
                        read_u8(&code, &mut pc)?;
                    }
                    let default = read_i32_code(&code, &mut pc)?;
                    let low = read_i32_code(&code, &mut pc)?;
                    let high = read_i32_code(&code, &mut pc)?;
                    let key = pop_i32(&mut stack)?;
                    let count = if high >= low {
                        (high as i64 - low as i64 + 1) as usize
                    } else {
                        0
                    };
                    let mut chosen = default;
                    for i in 0..count {
                        let offset = read_i32_code(&code, &mut pc)?;
                        if key >= low && key as i64 - low as i64 == i as i64 {
                            chosen = offset;
                        }
                    }
                    let target = opcode_pc as i32 + chosen;
                    pc = branch_target(&code, opcode_pc, target as usize)?;
                }
                0xAB => {
                    let padding = (4 - ((opcode_pc + 1) % 4)) % 4;
                    for _ in 0..padding {
                        read_u8(&code, &mut pc)?;
                    }
                    let default = read_i32_code(&code, &mut pc)?;
                    let npairs = read_i32_code(&code, &mut pc)?;
                    let key = pop_i32(&mut stack)?;
                    let mut chosen = default;
                    for _ in 0..npairs.max(0) {
                        let match_key = read_i32_code(&code, &mut pc)?;
                        let offset = read_i32_code(&code, &mut pc)?;
                        if match_key == key {
                            chosen = offset;
                        }
                    }
                    let target = opcode_pc as i32 + chosen;
                    pc = branch_target(&code, opcode_pc, target as usize)?;
                }
                0xC6 | 0xC7 => {
                    let offset = read_branch(&code, &mut pc, opcode_pc)?;
                    let value = pop(&mut stack)?;
                    let is_null = matches!(value, JValue::Null)
                        || matches!(value, JValue::Ref(handle) if handle.is_null());
                    if is_null == (op == 0xC6) {
                        pc = branch_target(&code, opcode_pc, offset)?;
                    }
                }
                0xAC => return Ok(Some(JValue::I32(pop_i32(&mut stack)?))),
                0xAD => return Ok(Some(JValue::I64(pop_i64(&mut stack)?))),
                0xAE | 0xAF => return Ok(Some(JValue::F64(pop_f64(&mut stack)?))),
                0xB0 => {
                    let value = pop(&mut stack)?;
                    return Ok(Some(value));
                }
                0xB1 => return Ok(None),
                0xB2 | 0xB3 => {
                    let index = read_u16(&code, &mut pc)?;
                    let (ref_class, field_name, descriptor) = cp_member_ref(&cp, index)?;
                    if self.enum_index.is_some() && descriptor == format!("L{ref_class};") {
                        self.ensure_class_loaded(&ref_class);
                    }
                    let mut owner = self.static_owner(&ref_class, &field_name, &descriptor);
                    if owner.is_none() {
                        if op == 0xB2
                            && let Some(value) = self.resolve_static_field_shim(
                                &ref_class,
                                &field_name,
                                &descriptor,
                                rt,
                            )
                        {
                            stack.push(value);
                            continue;
                        }
                        if op == 0xB3
                            && self
                                .static_field_shims
                                .keys()
                                .any(|(o, n, _)| o == &ref_class && n == &field_name)
                        {
                            let value = pop(&mut stack)?;
                            self.resolved_static_fields.insert(
                                (ref_class, field_name, descriptor),
                                value,
                            );
                            continue;
                        }
                        if op == 0xB2 {
                            // Inherited static field on an external superclass.
                            let mut resolved = None;
                            let mut current = Some(ref_class.clone());
                            let mut visited: BTreeSet<String> = BTreeSet::new();
                            while let Some(class_name) = current {
                                if !visited.insert(class_name.clone()) {
                                    break;
                                }
                                let Some(class) = self.classes.get(&class_name) else {
                                    break;
                                };
                                let next = class.super_name.clone();
                                if let Some(super_name) = next {
                                    if !self.classes.contains_key(&super_name)
                                        && let Some(value) = self.resolve_static_field_shim(
                                            &super_name,
                                            &field_name,
                                            &descriptor,
                                            rt,
                                        )
                                    {
                                        resolved = Some(value);
                                        break;
                                    }
                                    current = Some(super_name);
                                } else {
                                    break;
                                }
                            }
                            if let Some(value) = resolved {
                                stack.push(value);
                                continue;
                            }
                        }
                        // No shim matched: lazily pull the owner and its
                        // superclass chain, then resolve the real field.
                        let _ = self.ensure_class_loaded(&ref_class);
                        owner = self.static_owner(&ref_class, &field_name, &descriptor);
                    }
                    let Some(owner) = owner else {
                        return Err(ClassLoadError::FieldNotFound(format!(
                            "{ref_class}.{field_name}:{descriptor}"
                        )));
                    };
                    if self.platform_loaded.contains(&owner) {
                        if op == 0xB2
                            && let Some(value) = self.resolve_static_field_shim(
                                &owner,
                                &field_name,
                                &descriptor,
                                rt,
                            )
                        {
                            stack.push(value);
                            continue;
                        }
                        if op == 0xB3
                            && self
                                .static_field_shims
                                .keys()
                                .any(|(o, n, _)| o == &owner && n == &field_name)
                        {
                            let value = pop(&mut stack)?;
                            self.resolved_static_fields.insert(
                                (ref_class, field_name.clone(), descriptor),
                                value,
                            );
                            self.statics.insert((owner, field_name), value);
                            continue;
                        }
                    }
                    // Initialize the declaring class once. A second attempt
                    // can repeat writes and mask the original exception.
                    if let Err(error) = self.ensure_for_access(&owner, Some(defining_class), rt) {
                        pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?;
                        continue;
                    }
                    if op == 0xB2 {
                        let value = self
                            .statics
                            .get(&(owner.clone(), field_name.clone()))
                            .copied()
                            .unwrap_or_else(|| default_value(&descriptor));
                        stack.push(value);
                    } else {
                        let value = pop(&mut stack)?;
                        self.statics.insert((owner, field_name), value);
                    }
                }
                0xB4 | 0xB5 => {
                    let index = read_u16(&code, &mut pc)?;
                    let (ref_class, field_name, descriptor) = cp_member_ref(&cp, index)?;
                    let Some(slot) = self.field_slot(&ref_class, &field_name, &descriptor) else {
                        if !self.classes.contains_key(&ref_class)
                            || self.has_external_ancestor(&ref_class)
                        {
                            // Instance field on an external shim class, or
                            // inherited from an external superclass whose
                            // layout is unavailable: consume the receiver
                            // (and store value) with descriptor defaults.
                            let receiver = pop(&mut stack)?;
                            if op == 0xB5 {
                                let _value = pop(&mut stack)?;
                            } else {
                                let value = receiver.as_ref().and_then(|handle| self.shim_instance_field(
                                    handle, &ref_class, &field_name, &descriptor,
                                ));
                                stack.push(value.unwrap_or_else(|| default_value(&descriptor)));
                            }
                            continue;
                        }
                        return Err(ClassLoadError::FieldNotFound(format!(
                            "{ref_class}.{field_name}:{descriptor}"
                        )));
                    };
                    if op == 0xB4 {
                        let handle = pop_ref(&mut stack).map_err(|err| {
                            invalid(format!("getfield {ref_class}.{field_name}: {err}"))
                        })?;
                        if ref_class == "java/lang/String"
                            && let Some(val) =
                                self.string_virtual_field(handle, &field_name, &descriptor, rt)
                        {
                            stack.push(val);
                            continue;
                        }
                        let value = rt
                            .heap
                            .get_field(handle, slot)
                            .map_err(|err| invalid(format!("getfield {ref_class}.{field_name} {err:?}")))?;
                        stack.push(if value == JValue::Null {
                            default_value(&descriptor)
                        } else {
                            value
                        });
                    } else {
                        let value = pop(&mut stack)?;
                        let handle = pop_ref(&mut stack).map_err(|err| {
                            invalid(format!("putfield {ref_class}.{field_name}: {err}"))
                        })?;
                        rt.heap
                            .set_field(handle, slot, value)
                            .map_err(|err| {
                                let concrete = self.concrete_class_of_maybe(JValue::Ref(handle), rt);
                                invalid(format!("putfield {ref_class}.{field_name}:{descriptor} on {concrete:?}: {err:?}"))
                            })?;
                    }
                }
                0xB6..=0xB9 => {
                    let index = read_u16(&code, &mut pc)?;
                    if op == 0xB9 {
                        read_u8(&code, &mut pc)?;
                        read_u8(&code, &mut pc)?;
                    }
                    let (owner, name, descriptor) = cp_member_ref(&cp, index)?;
                    let params = method_param_count(&descriptor)?;
                    let is_static = op == 0xB8;
                    let total = params + usize::from(!is_static);
                    let mut popped: Vec<JValue> = Vec::with_capacity(total);
                    for _ in 0..total {
                        popped.push(pop(&mut stack)?);
                    }
                    popped.reverse();
                    let (receiver, call_args) = if is_static {
                        (None, popped)
                    } else {
                        let recv = popped.first().copied();
                        (recv, popped[1..].to_vec())
                    };
                    let kind = match op {
                        0xB6 => InvokeKind::Virtual,
                        0xB7 => InvokeKind::Special,
                        0xB8 => InvokeKind::Static,
                        _ => InvokeKind::Interface,
                    };
                    let result = match self.dispatch_invoke(
                        kind,
                        &owner,
                        &name,
                        &descriptor,
                        receiver,
                        call_args,
                        Some(defining_class),
                        rt,
                    ) {
                        Ok(value) => value,
                        Err(error) => {
                            pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?;
                            continue;
                        }
                    };
                    if method_return_type(&descriptor)? != 'V' {
                        match result {
                            Some(value) => stack.push(value),
                            None => {
                                return Err(invalid(format!(
                                    "{owner}.{name}{descriptor} returned no value"
                                )));
                            }
                        }
                    }
                }
                0xBA => {
                    let index = read_u16(&code, &mut pc)?;
                    read_u8(&code, &mut pc)?;
                    read_u8(&code, &mut pc)?;
                    let (bootstrap_idx, idy_name, idy_descriptor) = match cp
                        .get(usize::from(index))
                    {
                        Some(CpEntry::InvokeDynamic {
                            bootstrap,
                            index: nat_index,
                        }) => {
                            let (name, descriptor) = cp_name_and_type(&cp, *nat_index)?;
                            (*bootstrap, name, descriptor)
                        }
                        slot => {
                            return Err(invalid(format!(
                                "invokedynamic index {index} is not InvokeDynamic: {slot:?}"
                            )));
                        }
                    };
                    let params = method_param_count(&idy_descriptor)?;
                    let mut idy_args: Vec<JValue> = Vec::with_capacity(params);
                    for _ in 0..params {
                        idy_args.push(pop(&mut stack)?);
                    }
                    idy_args.reverse();
                    let bootstrap = bootstrap_methods.get(usize::from(bootstrap_idx));
                    let is_concat = bootstrap
                        .and_then(|entry| {
                            match cp.get(usize::from(entry.method_handle_index)) {
                                Some(CpEntry::MethodHandle { index, .. }) => {
                                    cp_member_ref(&cp, *index).ok()
                                }
                                _ => None,
                            }
                        })
                        .map(|(owner, name, _)| {
                            owner == "java/lang/invoke/StringConcatFactory"
                                && name == "makeConcatWithConstants"
                        })
                        .unwrap_or(false);
                    let object_methods = bootstrap.and_then(|entry| {
                        let (b_owner, b_name, _) = match cp
                            .get(usize::from(entry.method_handle_index))
                        {
                            Some(CpEntry::MethodHandle { index, .. }) => {
                                cp_member_ref(&cp, *index).ok()?
                            }
                            _ => return None,
                        };
                        if b_owner != "java/lang/runtime/ObjectMethods" || b_name != "bootstrap" {
                            return None;
                        }
                        let mut record_class = String::new();
                        let mut field_names = String::new();
                        for arg in &entry.arguments {
                            match cp.get(usize::from(*arg)) {
                                Some(CpEntry::Class { name_index }) => {
                                    record_class = cp_utf8(&cp, *name_index).ok()?;
                                }
                                Some(CpEntry::String { string_index }) => {
                                    field_names = cp_utf8(&cp, *string_index).ok()?;
                                }
                                _ => {}
                            }
                        }
                        Some((record_class, field_names))
                    });
                    let lambda_target = bootstrap.and_then(|entry| {
                        let arg1 = entry.arguments.get(1).copied()?;
                        let (kind, mh_index) = match cp.get(usize::from(arg1)) {
                            Some(CpEntry::MethodHandle { kind, index }) => (*kind, *index),
                            _ => return None,
                        };
                        let (t_owner, t_name, t_desc) = cp_member_ref(&cp, mh_index).ok()?;
                        let (b_owner, b_name, _) = bootstrap
                            .and_then(|e| {
                                match cp.get(usize::from(e.method_handle_index)) {
                                    Some(CpEntry::MethodHandle { index, .. }) => {
                                        cp_member_ref(&cp, *index).ok()
                                    }
                                    _ => None,
                                }
                            })?;
                        if b_owner == "java/lang/invoke/LambdaMetafactory"
                            && (b_name == "metafactory" || b_name == "altMetafactory")
                        {
                            Some((t_owner, t_name, t_desc, kind))
                        } else {
                            None
                        }
                    });
                    let type_switch = bootstrap.and_then(|entry| {
                        let (b_owner, b_name, _) = match cp
                            .get(usize::from(entry.method_handle_index))
                        {
                            Some(CpEntry::MethodHandle { index, .. }) => {
                                cp_member_ref(&cp, *index).ok()?
                            }
                            _ => return None,
                        };
                        if b_owner == "java/lang/runtime/SwitchBootstraps" && b_name == "typeSwitch" {
                            Some(entry.arguments.clone())
                        } else {
                            None
                        }
                    });
                    if let Some(label_args) = type_switch {
                        let value = idy_args.first().copied().unwrap_or(JValue::Null);
                        let start = idy_args
                            .get(1)
                            .and_then(|v| v.as_i32())
                            .unwrap_or(0)
                            .max(0) as usize;
                        let mut matched: i32 = -1;
                        for (label_index, arg) in label_args.iter().enumerate().skip(start) {
                            let Some(CpEntry::Class { name_index }) = cp.get(usize::from(*arg)) else {
                                continue;
                            };
                            let Ok(target) = cp_utf8(&cp, *name_index) else {
                                continue;
                            };
                            let is_match = value
                                .as_ref()
                                .is_some_and(|handle| self.is_instance_of_name(handle, &target, rt));
                            if is_match {
                                matched = label_index as i32;
                                break;
                            }
                        }
                        stack.push(JValue::I32(matched));
                    } else if let Some((t_owner, t_name, t_desc, kind)) = lambda_target {
                        let interface_name = idy_descriptor
                            .rsplit_once(')')
                            .and_then(|(_, ret)| {
                                ret.strip_prefix('L').and_then(|s| s.strip_suffix(';'))
                            })
                            .unwrap_or("")
                            .to_owned();
                        let sam_descriptor = bootstrap
                            .and_then(|entry| entry.arguments.first().copied())
                            .and_then(|arg_index| match cp.get(usize::from(arg_index)) {
                                Some(CpEntry::MethodType { descriptor_index }) => {
                                    cp_utf8(&cp, *descriptor_index).ok()
                                }
                                _ => None,
                            })
                            .unwrap_or_default();
                        let handle = self.capture_lambda(
                            CapturedLambda {
                                owner: t_owner,
                                name: t_name,
                                descriptor: t_desc,
                                sam_name: idy_name.clone(),
                                sam_descriptor,
                                interface_name,
                                ref_kind: kind,
                                captured: idy_args.clone(),
                            },
                            rt,
                        );
                        stack.push(JValue::Ref(handle));
                    } else if is_concat {
                        let recipe = bootstrap
                            .and_then(|entry| entry.arguments.first().copied())
                            .and_then(|arg_index| match cp.get(usize::from(arg_index)) {
                                Some(CpEntry::String { string_index }) => {
                                    cp_utf8(&cp, *string_index).ok()
                                }
                                _ => None,
                            })
                            .ok_or_else(|| {
                                invalid("StringConcatFactory missing recipe string")
                            })?;
                        let mut out = String::new();
                        let types = descriptor_param_types(&idy_descriptor)?;
                        let mut arg_iter = idy_args.iter().zip(types);
                        for ch in recipe.chars() {
                            if ch == '\u{1}' {
                                if let Some((value, ty)) = arg_iter.next() {
                                    match (ty.as_str(), *value) {
                                        ("Z", JValue::I32(v)) => out.push_str(if v == 0 { "false" } else { "true" }),
                                        ("C", JValue::I32(v)) => out.push_str(&String::from_utf16_lossy(&[v as u16])),
                                        _ => out.push_str(&indy_arg_string(*value, rt)),
                                    }
                                }
                            } else {
                                out.push(ch);
                            }
                        }
                        let handle = rt.heap.alloc_string(out);
                        stack.push(JValue::Ref(handle));
                    } else if let Some((record_class, field_names)) = object_methods {
                        let fields: Vec<String> = field_names
                            .split(';')
                            .filter(|name| !name.is_empty())
                            .map(ToOwned::to_owned)
                            .collect();
                        let receiver = idy_args.first().copied().unwrap_or(JValue::Null);
                        match idy_name.as_str() {
                            "toString" => {
                                let simple = record_class
                                    .rsplit(['/', '$'])
                                    .next()
                                    .unwrap_or(&record_class);
                                let mut parts: Vec<String> = Vec::with_capacity(fields.len());
                                for field in &fields {
                                    let value =
                                        self.record_field_value(receiver, field, rt);
                                    let text = self.record_value_string(value, rt);
                                    parts.push(format!("{field}={text}"));
                                }
                                let out =
                                    format!("{simple}[{}]", parts.join(", "));
                                let handle = rt.heap.alloc_string(out);
                                stack.push(JValue::Ref(handle));
                            }
                            "hashCode" => {
                                let mut hash: i32 = 0;
                                for field in &fields {
                                    let value =
                                        self.record_field_value(receiver, field, rt);
                                    let field_hash = Self::record_value_hash(value, rt);
                                    hash = hash.wrapping_mul(31).wrapping_add(field_hash);
                                }
                                stack.push(JValue::I32(hash));
                            }
                            "equals" => {
                                let other = idy_args.get(1).copied().unwrap_or(JValue::Null);
                                let equal = match (receiver, other) {
                                    (JValue::Ref(a), JValue::Ref(b)) if a == b => true,
                                    (JValue::Ref(_), JValue::Ref(_)) => {
                                        let same_class = match (
                                            self.concrete_class_of_maybe(receiver, rt),
                                            self.concrete_class_of_maybe(other, rt),
                                        ) {
                                            (Some(ca), Some(cb)) => ca == cb,
                                            _ => false,
                                        };
                                        if !same_class {
                                            false
                                        } else {
                                            fields.iter().all(|field| {
                                                let lhs = self.record_field_value(
                                                    receiver, field, rt,
                                                );
                                                let rhs = self.record_field_value(
                                                    other, field, rt,
                                                );
                                                self.record_values_equal(lhs, rhs, rt)
                                            })
                                        }
                                    }
                                    _ => false,
                                };
                                stack.push(JValue::I32(i32::from(equal)));
                            }
                            other => {
                                return Err(invalid(format!(
                                    "ObjectMethods unsupported operation {other}"
                                )));
                            }
                        }
                    } else if let Some(result) = self.call_shim(
                        "<invokedynamic>",
                        &idy_name,
                        &idy_descriptor,
                        &idy_args,
                        rt,
                    ) {
                        if method_return_type(&idy_descriptor)? != 'V' {
                            match result? {
                                Some(value) => stack.push(value),
                                None => {
                                    return Err(invalid(format!(
                                        "invokedynamic {idy_name}{idy_descriptor} returned no value"
                                    )));
                                }
                            }
                        }
                    } else {
                        return Err(invalid(format!(
                            "unsupported invokedynamic {idy_name}{idy_descriptor} at {opcode_pc} in {defining_class}.{frame_name}{frame_desc}"
                        )));
                    }
                }
                0xC0 => {
                    read_u16(&code, &mut pc)?;
                    let value = pop(&mut stack)?;
                    stack.push(value);
                }
                0xC1 => {
                    let index = read_u16(&code, &mut pc)?;
                    let target = cp_class_name(&cp, index)?;
                    let value = pop(&mut stack)?;
                    let result = match value {
                        JValue::Null => 0,
                        JValue::Ref(handle) if handle.is_null() => 0,
                        JValue::Ref(handle) => {
                            i32::from(self.is_instance_of_name(handle, &target, rt))
                        }
                        _ => 0,
                    };
                    stack.push(JValue::I32(result));
                }
                0xC2 | 0xC3 => {
                    pop(&mut stack)?;
                }
                0xBC => {
                    let atype = read_u8(&code, &mut pc)?;
                    let count = pop_i32(&mut stack)?;
                    if count < 0 {
                        return Err(invalid(format!("newarray negative count {count}")));
                    }
                    let (array_class, default) = match atype {
                        4 => (CLASS_ARRAY_BOOL, JValue::I32(0)),
                        5 => (CLASS_ARRAY_CHAR, JValue::I32(0)),
                        6 => (CLASS_ARRAY_FLOAT, JValue::F64(0.0)),
                        7 => (CLASS_ARRAY_DOUBLE, JValue::F64(0.0)),
                        8 => (CLASS_ARRAY_BYTE, JValue::I32(0)),
                        9 => (CLASS_ARRAY_SHORT, JValue::I32(0)),
                        10 => (CLASS_ARRAY_INT, JValue::I32(0)),
                        11 => (CLASS_ARRAY_LONG, JValue::I64(0)),
                        other => {
                            return Err(invalid(format!("newarray bad atype {other}")));
                        }
                    };
                    check_array_size(&[count], defining_class)?;
                    let handle =
                        self.alloc_typed_array(rt, array_class, count as usize, default);
                    stack.push(JValue::Ref(handle));
                }
                0xBD => {
                    read_u16(&code, &mut pc)?;
                    let count = pop_i32(&mut stack)?;
                    if count < 0 {
                        return Err(invalid(format!("anewarray negative count {count}")));
                    }
                    check_array_size(&[count], defining_class)?;
                    let handle = self.alloc_array(rt, count as usize, JValue::Null);
                    stack.push(JValue::Ref(handle));
                }
                0xBE => {
                    let array = pop(&mut stack)?;
                    let handle = match array {
                        JValue::Ref(handle) => handle,
                        JValue::Null => ObjHandle(0),
                        _ => return Err(invalid(format!("arraylength on {array:?} at {opcode_pc} in {defining_class}.{frame_name}{frame_desc}"))),
                    };
                    match self.array_len(rt, handle) {
                        Ok(len) => stack.push(JValue::I32(len as i32)),
                        Err(error) => pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?,
                    }
                }
                0xBB => {
                    let index = read_u16(&code, &mut pc)?;
                    let class_name = cp_class_name(&cp, index)?;
                    let handle = self.new_bytecode_object(&class_name, Some(defining_class), rt)?;
                    stack.push(JValue::Ref(handle));
                }
                0xBF => {
                    let error = match pop(&mut stack)? {
                        JValue::Ref(handle) if !handle.is_null() => self.thrown(handle, rt),
                        JValue::Null | JValue::Ref(_) => self.implicit_exception("java/lang/NullPointerException", rt),
                        _ => return Err(invalid("athrow requires an object")),
                    };
                    pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?;
                }
                0xC4 => {
                    let wide_op = read_u8(&code, &mut pc)?;
                    match wide_op {
                        0x84 => {
                            let index = usize::from(read_u16(&code, &mut pc)?);
                            let delta = read_i16(&code, &mut pc)?;
                            let current = local_get(&locals, index).as_i32().unwrap_or(0);
                            local_set(
                                &mut locals,
                                index,
                                JValue::I32(current.wrapping_add(i32::from(delta))),
                            );
                        }
                        0x15..=0x19 => {
                            let index = usize::from(read_u16(&code, &mut pc)?);
                            stack.push(local_get(&locals, index));
                        }
                        0x36..=0x3A => {
                            let index = usize::from(read_u16(&code, &mut pc)?);
                            let value = pop(&mut stack)?;
                            local_set(&mut locals, index, value);
                        }
                        other_wide => {
                            return Err(invalid(format!(
                                "wide opcode 0x{other_wide:02x} at {opcode_pc}"
                            )));
                        }
                    }
                }
                0xC5 => {
                    read_u16(&code, &mut pc)?;
                    let dimensions = usize::from(read_u8(&code, &mut pc)?);
                    if dimensions == 0 {
                        return Err(invalid("multianewarray with zero dimensions"));
                    }
                    let mut dims: Vec<i32> = Vec::with_capacity(dimensions);
                    for _ in 0..dimensions {
                        dims.push(pop_i32(&mut stack)?);
                    }
                    dims.reverse();
                    check_array_size(&dims, defining_class)?;
                    let handle = self.alloc_multianewarray(rt, &dims)?;
                    stack.push(JValue::Ref(handle));
                }
                0xC8 => {
                    let offset = read_i32_code(&code, &mut pc)?;
                    let target = opcode_pc as i32 + offset;
                    if target < 0 || target as usize > code.len() {
                        return Err(invalid(format!("goto_w to {target} out of range")));
                    }
                    pc = target as usize;
                }
                other => {
                    return Err(invalid(format!(
                        "opcode 0x{other:02x} at {opcode_pc} in {defining_class}.{frame_name}{frame_desc}"
                    )));
                }
            }
        }
    }

    pub(super) fn ldc_value(
        &mut self,
        cp: &[CpEntry],
        index: usize,
        rt: &mut McRuntime,
    ) -> Result<JValue, ClassLoadError> {
        match cp.get(index) {
            Some(CpEntry::Integer(value)) => Ok(JValue::I32(*value)),
            Some(CpEntry::Float(value)) => Ok(JValue::F64(f64::from(*value))),
            Some(CpEntry::String { string_index }) => {
                let text = cp_utf8(cp, *string_index)?;
                Ok(JValue::Ref(rt.heap.intern_string(text, None)))
            }
            Some(CpEntry::Class { name_index }) => {
                let class_name = cp_utf8(cp, *name_index)?;
                Ok(self.class_object_for_name(&class_name, rt))
            }
            slot => Err(invalid(format!("ldc index {index} unsupported: {slot:?}"))),
        }
    }

    pub(super) fn concrete_class_of_maybe(
        &self,
        value: JValue,
        rt: &McRuntime,
    ) -> Option<String> {
        let JValue::Ref(handle) = value else {
            return None;
        };
        let class_id = rt.heap.class_id_of(handle)?;
        self.class_name_of_id(class_id).map(str::to_owned)
    }

    pub(super) fn record_field_value(
        &self,
        receiver: JValue,
        field_name: &str,
        rt: &McRuntime,
    ) -> JValue {
        let JValue::Ref(handle) = receiver else {
            return JValue::Null;
        };
        if let Some(concrete) = self.concrete_class_of_maybe(receiver, rt) {
            let slot = self.classes.get(&concrete).and_then(|class| {
                class.instance_field_slots.get(field_name).copied().or_else(|| {
                    self.layout_entries(&concrete)
                        .into_iter()
                        .rev()
                        .find(|entry| entry.name == field_name)
                        .map(|entry| entry.slot)
                })
            });
            if let Some(slot) = slot
                && let Ok(value) = rt.heap.get_field(handle, slot)
            {
                return value;
            }
        }
        JValue::Null
    }

    pub(super) fn record_value_string(&mut self, value: JValue, rt: &mut McRuntime) -> String {
        match value {
            JValue::Null => "null".to_owned(),
            JValue::I32(v) => v.to_string(),
            JValue::I64(v) => v.to_string(),
            JValue::F64(v) => format_float(v),
            JValue::Ref(handle) => {
                if let Ok(text) = rt.heap.java_string(handle) {
                    return text.to_owned();
                }
                if let Ok(Some(JValue::Ref(result))) =
                    self.invoke_virtual(handle, "toString", "()Ljava/lang/String;", &[], rt)
                    && let Ok(text) = rt.heap.java_string(result)
                {
                    return text.to_owned();
                }
                format!("object#{}", handle.0)
            }
        }
    }

    pub(super) fn record_value_hash(value: JValue, rt: &McRuntime) -> i32 {
        match value {
            JValue::Null => 0,
            JValue::I32(v) => v,
            JValue::I64(v) => (v ^ (v >> 32)) as i32,
            JValue::F64(v) => {
                let bits = v.to_bits();
                (bits ^ (bits >> 32)) as i32
            }
            JValue::Ref(handle) => match rt.heap.java_string(handle) {
                Ok(text) => {
                    let mut hash: i32 = 0;
                    for unit in text.encode_utf16() {
                        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
                    }
                    hash
                }
                Err(_) => handle.0,
            },
        }
    }

    pub(super) fn record_values_equal(
        &self,
        lhs: JValue,
        rhs: JValue,
        rt: &McRuntime,
    ) -> bool {
        match (lhs, rhs) {
            (JValue::Ref(a), JValue::Ref(b)) => {
                if a == b {
                    return true;
                }
                match (rt.heap.java_string(a), rt.heap.java_string(b)) {
                    (Ok(sa), Ok(sb)) => sa == sb,
                    _ => false,
                }
            }
            _ => values_equal(lhs, rhs),
        }
    }

    pub(super) fn exec_bitwise(&self, op: u8, stack: &mut Vec<JValue>) -> Result<(), ClassLoadError> {
        // Long forms: 0x79 lshl, 0x7B lshr, 0x7D lushr, 0x7F land,
        // 0x81 lor, 0x83 lxor. Shifts take an i32 shift distance.
        if matches!(op, 0x79 | 0x7B | 0x7D) {
            let shift = pop_i32(stack)? as u32 & 63;
            let lhs = pop_i64(stack)?;
            let value = match op {
                0x79 => lhs.wrapping_shl(shift),
                0x7B => lhs.wrapping_shr(shift),
                _ => (lhs as u64).wrapping_shr(shift) as i64,
            };
            stack.push(JValue::I64(value));
            return Ok(());
        }
        if matches!(op, 0x7F | 0x81 | 0x83) {
            let rhs = pop_i64(stack)?;
            let lhs = pop_i64(stack)?;
            let value = match op {
                0x7F => lhs & rhs,
                0x81 => lhs | rhs,
                _ => lhs ^ rhs,
            };
            stack.push(JValue::I64(value));
            return Ok(());
        }
        if matches!(op, 0x78 | 0x7A | 0x7C) {
            let shift = pop_i32(stack)? as u32 & 31;
            let lhs = pop_i32(stack)?;
            let value = match op {
                0x78 => lhs.wrapping_shl(shift),
                0x7A => lhs.wrapping_shr(shift),
                _ => (lhs as u32).wrapping_shr(shift) as i32,
            };
            stack.push(JValue::I32(value));
            return Ok(());
        }
        let rhs = pop_i32(stack)?;
        let lhs = pop_i32(stack)?;
        let value = match op {
            0x7E => lhs & rhs,
            0x80 => lhs | rhs,
            0x82 => lhs ^ rhs,
            _ => {
                return Err(invalid(format!(
                    "unsupported bitwise opcode 0x{op:02x}"
                )));
            }
        };
        stack.push(JValue::I32(value));
        Ok(())
    }

    pub(super) fn exec_arith(&mut self, op: u8, stack: &mut Vec<JValue>, rt: &mut McRuntime) -> Result<(), ClassLoadError> {
        if matches!(op, 0x76 | 0x77) {
            let value = pop_f64(stack)?;
            stack.push(JValue::F64(if op == 0x76 { f64::from(-(value as f32)) } else { -value }));
            return Ok(());
        }
        if matches!(
            op,
            0x62 | 0x63 | 0x66 | 0x67 | 0x6A | 0x6B | 0x6E | 0x6F | 0x72 | 0x73
        ) {
            let rhs = pop_f64(stack)?;
            let lhs = pop_f64(stack)?;
            // Float and double share a stack representation, but Java rounds
            // each float operation to binary32 before the next instruction.
            let value = if op & 1 == 0 {
                let (lhs, rhs) = (lhs as f32, rhs as f32);
                f64::from(match op {
                    0x62 => lhs + rhs,
                    0x66 => lhs - rhs,
                    0x6A => lhs * rhs,
                    0x6E => lhs / rhs,
                    _ => lhs % rhs,
                })
            } else {
                match op {
                    0x63 => lhs + rhs,
                    0x67 => lhs - rhs,
                    0x6B => lhs * rhs,
                    0x6F => lhs / rhs,
                    _ => lhs % rhs,
                }
            };
            stack.push(JValue::F64(value));
            return Ok(());
        }
        // Long forms sit beside the int forms (0x61/65/69/6D/71).
        if matches!(op, 0x61 | 0x65 | 0x69 | 0x6D | 0x71) {
            let rhs = pop_i64(stack)?;
            let lhs = pop_i64(stack)?;
            let value = match op {
                0x61 => lhs.wrapping_add(rhs),
                0x65 => lhs.wrapping_sub(rhs),
                0x69 => lhs.wrapping_mul(rhs),
                0x6D | 0x71 if rhs == 0 => {
                    return Err(self.implicit_exception("java/lang/ArithmeticException", rt));
                }
                0x6D => lhs.wrapping_div(rhs),
                _ => lhs.wrapping_rem(rhs),
            };
            stack.push(JValue::I64(value));
            return Ok(());
        }
        let rhs = pop_i32(stack)?;
        let lhs = pop_i32(stack)?;
        let value = match op {
            0x60 => lhs.wrapping_add(rhs),
            0x64 => lhs.wrapping_sub(rhs),
            0x68 => lhs.wrapping_mul(rhs),
            0x6C | 0x70 if rhs == 0 => {
                return Err(self.implicit_exception("java/lang/ArithmeticException", rt));
            }
            0x6C => lhs.wrapping_div(rhs),
            0x70 => lhs.wrapping_rem(rhs),
            _ => {
                return Err(invalid(format!("unsupported arithmetic opcode 0x{op:02x}")));
            }
        };
        stack.push(JValue::I32(value));
        Ok(())
    }
}

/// `MCHYPER_TRACE_THROW=<class substring>`: print where a matching Java
/// exception is raised and every frame it unwinds through. Read once.
fn trace_throw() -> Option<&'static str> {
    static FILTER: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    FILTER.get_or_init(|| std::env::var("MCHYPER_TRACE_THROW").ok()).as_deref()
}

pub(super) fn read_u8(code: &[u8], pc: &mut usize) -> Result<u8, ClassLoadError> {
    let byte = code
        .get(*pc)
        .copied()
        .ok_or_else(|| invalid("truncated bytecode"))?;
    *pc += 1;
    Ok(byte)
}

pub(super) fn read_u16(code: &[u8], pc: &mut usize) -> Result<u16, ClassLoadError> {
    let hi = read_u8(code, pc)?;
    let lo = read_u8(code, pc)?;
    Ok(u16::from_be_bytes([hi, lo]))
}

pub(super) fn read_i16(code: &[u8], pc: &mut usize) -> Result<i16, ClassLoadError> {
    Ok(read_u16(code, pc)? as i16)
}

pub(super) fn read_branch(code: &[u8], pc: &mut usize, opcode_pc: usize) -> Result<usize, ClassLoadError> {
    let offset = i32::from(read_i16(code, pc)?);
    let target = opcode_pc as i32 + offset;
    if target < 0 || target as usize > code.len() {
        return Err(invalid(format!("branch to {target} out of range")));
    }
    Ok(target as usize)
}

pub(super) fn branch_target(code: &[u8], _opcode_pc: usize, target: usize) -> Result<usize, ClassLoadError> {
    if target > code.len() {
        return Err(invalid(format!("branch to {target} out of range")));
    }
    Ok(target)
}

pub(super) fn pop_dup_narrow(stack: &mut Vec<JValue>) -> Result<JValue, ClassLoadError> {
    match pop(stack)? {
        JValue::I64(_) => Err(invalid("dup2_x1 requires a category-1 operand below the duplicated values")),
        // Both JVM float and double use F64 in the interpreter.
        JValue::F64(_) => Err(invalid("dup2_x1 needs the JVM width of a floating operand")),
        value => Ok(value),
    }
}

pub(super) fn pop(stack: &mut Vec<JValue>) -> Result<JValue, ClassLoadError> {
    stack.pop().ok_or(ClassLoadError::StackUnderflow)
}

pub(super) fn pop_i32(stack: &mut Vec<JValue>) -> Result<i32, ClassLoadError> {
    match pop(stack)? {
        JValue::I32(value) => Ok(value),
        JValue::I64(value) => Ok(value as i32),
        JValue::Null => Ok(0),
        value => Err(invalid(format!("expected i32 operand, got {value:?}"))),
    }
}

pub(super) fn pop_i64(stack: &mut Vec<JValue>) -> Result<i64, ClassLoadError> {
    match pop(stack)? {
        JValue::I64(value) => Ok(value),
        JValue::I32(value) => Ok(i64::from(value)),
        JValue::Null => Ok(0),
        value => Err(invalid(format!("expected i64 operand, got {value:?}"))),
    }
}

pub(super) fn pop_f64(stack: &mut Vec<JValue>) -> Result<f64, ClassLoadError> {
    match pop(stack)? {
        JValue::F64(value) => Ok(value),
        JValue::I32(value) => Ok(f64::from(value)),
        JValue::I64(value) => Ok(value as f64),
        JValue::Null => Ok(0.0),
        value => Err(invalid(format!("expected f64 operand, got {value:?}"))),
    }
}

pub(super) fn pop_ref(stack: &mut Vec<JValue>) -> Result<ObjHandle, ClassLoadError> {
    match pop(stack)? {
        JValue::Ref(handle) => Ok(handle),
        JValue::Null => Err(invalid("null receiver")),
        value => Err(invalid(format!(
            "expected reference operand, got {value:?}"
        ))),
    }
}

pub(super) fn values_equal(lhs: JValue, rhs: JValue) -> bool {
    match (lhs, rhs) {
        (JValue::Null, JValue::Null) => true,
        (JValue::Ref(a), JValue::Ref(b)) => a == b,
        (JValue::I32(a), JValue::I32(b)) => a == b,
        (JValue::I64(a), JValue::I64(b)) => a == b,
        (JValue::F64(a), JValue::F64(b)) => a == b,
        _ => false,
    }
}

pub(super) fn local_get(locals: &[JValue], index: usize) -> JValue {
    locals.get(index).copied().unwrap_or(JValue::Null)
}

pub(super) fn local_set(locals: &mut Vec<JValue>, index: usize, value: JValue) {
    if index >= locals.len() {
        locals.resize(index + 1, JValue::Null);
    }
    locals[index] = value;
}

pub(super) fn read_i32_code(code: &[u8], pc: &mut usize) -> Result<i32, ClassLoadError> {
    let mut bytes = [0_u8; 4];
    for byte in &mut bytes {
        *byte = read_u8(code, pc)?;
    }
    Ok(i32::from_be_bytes(bytes))
}

/// Conversions `0x85..=0x93` (`i2l` .. `i2s`).
pub(super) fn exec_conversion(op: u8, stack: &mut Vec<JValue>) -> Result<(), ClassLoadError> {
    let value = match op {
        0x85 => JValue::I64(i64::from(pop_i32(stack)?)),
        0x86 => JValue::F64(f64::from(pop_i32(stack)? as f32)),
        0x87 => JValue::F64(f64::from(pop_i32(stack)?)),
        0x88 => JValue::I32(pop_i64(stack)? as i32),
        0x89 => JValue::F64(pop_i64(stack)? as f32 as f64),
        0x8A => JValue::F64(pop_i64(stack)? as f64),
        0x8B => JValue::I32(pop_f64(stack)? as i32),
        0x8C => JValue::I64(pop_f64(stack)? as i64),
        0x8D => JValue::F64(pop_f64(stack)? as f32 as f64),
        0x8E => JValue::I32(pop_f64(stack)? as i32),
        0x8F => JValue::I64(pop_f64(stack)? as i64),
        0x90 => JValue::F64(pop_f64(stack)? as f32 as f64),
        0x91 => JValue::I32(i32::from(pop_i32(stack)? as i8)),
        0x92 => JValue::I32(i32::from(pop_i32(stack)? as u16)),
        0x93 => JValue::I32(i32::from(pop_i32(stack)? as i16)),
        _ => return Err(invalid(format!("unsupported conversion opcode 0x{op:02x}"))),
    };
    stack.push(value);
    Ok(())
}

/// Comparisons `0x94..=0x98` (`lcmp`, `fcmpl/g`, `dcmpl/g`); NaN
/// compares less for the `l` forms and greater for the `g` forms.
pub(super) fn exec_compare(op: u8, stack: &mut Vec<JValue>) -> Result<(), ClassLoadError> {
    let value = if op == 0x94 {
        let rhs = pop_i64(stack)?;
        let lhs = pop_i64(stack)?;
        lhs.cmp(&rhs) as i32
    } else {
        let rhs = pop_f64(stack)?;
        let lhs = pop_f64(stack)?;
        let greater_on_nan = matches!(op, 0x96 | 0x98);
        if lhs.is_nan() || rhs.is_nan() {
            if greater_on_nan { 1 } else { -1 }
        } else {
            lhs.partial_cmp(&rhs)
                .map_or(0, |ord| ord as i32)
        }
    };
    stack.push(JValue::I32(value));
    Ok(())
}

pub(super) fn format_float(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".to_owned()
        } else {
            "-Infinity".to_owned()
        };
    }
    if value.fract() == 0.0 && value.abs() < 1.0e15 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

/// Stringifies one `invokedynamic` concat argument.
pub(super) fn indy_arg_string(value: JValue, rt: &McRuntime) -> String {
    match value {
        JValue::Null => "null".to_owned(),
        JValue::I32(int_value) => int_value.to_string(),
        JValue::I64(long_value) => long_value.to_string(),
        JValue::F64(float_value) => format_float(float_value),
        JValue::Ref(handle) => rt
            .heap
            .java_string(handle)
            .map_or_else(|_| "null".to_owned(), ToOwned::to_owned),
    }
}

