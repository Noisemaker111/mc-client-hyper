//! Shims standing in for Log4j `LogManager`, `Configurator` and stack locator.

use super::*;

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for desc in [
        "(I)Ljava/lang/Class;",
        "(Ljava/lang/String;)Ljava/lang/Class;",
        "(Ljava/lang/Class;)Ljava/lang/Class;",
        "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/Class;",
    ] {
        reg_ctx(loader, state, count, "org/apache/logging/log4j/util/StackLocatorUtil", "getCallerClass", desc, |loader, _, rt, _| {
            Ok(Some(loader.class_object_for_name("java/lang/Object", rt)))
        });
    }
    for desc in [
        "(Z)Lorg/apache/logging/log4j/spi/LoggerContext;",
        "(Ljava/lang/ClassLoader;Z)Lorg/apache/logging/log4j/spi/LoggerContext;",
        "(Ljava/lang/ClassLoader;ZLjava/net/URI;)Lorg/apache/logging/log4j/spi/LoggerContext;",
    ] {
        reg(loader, state, count, "org/apache/logging/log4j/LogManager", "getContext", desc, |_, rt, _| {
            Ok(Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0))))
        });
    }
    for desc in [
        "(Ljava/lang/String;Lorg/apache/logging/log4j/Level;)V",
        "(Ljava/util/Map;)V",
        "(Ljava/lang/Class;Lorg/apache/logging/log4j/Level;)V",
    ] {
        reg(loader, state, count, "org/apache/logging/log4j/core/config/Configurator", "setLevel", desc, |_, _, _| {
            Ok(None)
        });
    }
    for owner in ["org/apache/logging/log4j/Logger", "org/slf4j/Logger"] {
        for method in ["info", "warn", "error", "debug", "trace", "fatal"] {
            for desc in [
                "(Ljava/lang/String;)V",
                "(Ljava/lang/Object;)V",
                "(Ljava/lang/String;Ljava/lang/Object;)V",
                "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
                "(Ljava/lang/String;[Ljava/lang/Object;)V",
                "(Ljava/lang/String;Ljava/lang/Throwable;)V",
                "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;)V",
                "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;Ljava/lang/Object;)V",
                "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
                "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;[Ljava/lang/Object;)V",
                "(Lorg/slf4j/Marker;Ljava/lang/String;)V",
                "(Lorg/slf4j/Marker;Ljava/lang/String;Ljava/lang/Object;)V",
            ] {
                reg(loader, state, count, owner, method, desc, |_, _, _| Ok(None));
            }
        }
        for method in ["isDebugEnabled", "isTraceEnabled", "isInfoEnabled", "isWarnEnabled", "isErrorEnabled"] {
            reg(loader, state, count, owner, method, "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
        }
    }
}

#[cfg(test)]
mod tests;
