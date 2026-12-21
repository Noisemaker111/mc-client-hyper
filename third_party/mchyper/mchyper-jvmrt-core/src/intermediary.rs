//! Read the MMT VersionMap.Table v1 snapshot once per classpath.
//! Link symbols in parsed classes, leaving string literals and the on-disk jars alone.
use super::{ClassLoadError, CpEntry, LoadedClass, cp_member_ref, cp_utf8, invalid, parse_jvm_class};
use crate::platform_loader::PlatformClassIndex;
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

type Index = HashMap<String, (u32, u32)>;

struct ApplicationNames<'a> {
    index: Option<&'a PlatformClassIndex>,
    classes: HashMap<String, Option<Rc<LoadedClass>>>,
    visiting: HashSet<String>,
}

fn local_member(class: &LoadedClass, name: &str, desc: &str) -> bool {
    if desc.starts_with('(') {
        class.methods.iter().any(|method| {
            method.name == name && method.descriptor == desc
                && (method.is_static || method.access_flags & 0x0002 != 0)
        })
    } else {
        class.fields.iter().any(|field| field.name == name && field.descriptor == desc)
    }
}

pub struct Intermediary {
    pool: Vec<String>,
    classes: HashMap<String, u32>,
    named_classes: HashMap<String, String>,
    methods: Index,
    fields: Index,
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid MMT name snapshot")
}

fn word(data: &mut &[u8]) -> io::Result<u32> {
    let mut bytes = [0; 4];
    data.read_exact(&mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}

fn text(data: &mut &[u8]) -> io::Result<String> {
    let mut size = [0; 2];
    data.read_exact(&mut size)?;
    let bytes = data
        .split_off(..usize::from(u16::from_be_bytes(size)))
        .ok_or_else(bad)?;
    String::from_utf8(bytes.to_vec()).map_err(|_| bad())
}

impl Intermediary {
    pub fn decode(mut data: &[u8]) -> io::Result<Self> {
        if word(&mut data)? != 0x4d4d544d || word(&mut data)? != 1 {
            return Err(bad());
        }
        let mut pool = Vec::new();
        for _ in 0..word(&mut data)? {
            pool.push(text(&mut data)?);
        }
        let get = |index: u32| pool.get(index as usize).ok_or_else(bad);
        let mut classes = HashMap::new();
        for _ in 0..word(&mut data)? {
            let source = get(word(&mut data)?)?;
            let target = word(&mut data)?;
            get(target)?;
            if classes.insert(source.clone(), target).is_some() {
                return Err(bad());
            }
        }
        let mut methods = HashMap::new();
        let mut fields = HashMap::new();
        for table in [&mut methods, &mut fields] {
            for _ in 0..word(&mut data)? {
                let key = text(&mut data)?;
                get(word(&mut data)?)?; // named owner
                let name = word(&mut data)?;
                get(name)?;
                get(word(&mut data)?)?; // named descriptor
                let desc = word(&mut data)?;
                if desc == u32::MAX {
                    continue;
                }
                get(desc)?;
                if table.insert(key, (name, desc)).is_some() {
                    return Err(bad());
                }
            }
        }
        if classes.is_empty() || !data.is_empty() {
            return Err(bad());
        }
        let named_classes = classes
            .iter()
            .map(|(source, &target)| (pool[target as usize].clone(), source.clone()))
            .collect();
        Ok(Self {
            pool,
            classes,
            named_classes,
            methods,
            fields,
        })
    }

    fn class<'a>(&'a self, s: &'a str) -> &'a str {
        self.classes
            .get(s)
            .map_or(s, |&index| &self.pool[index as usize])
    }

    fn descriptor(&self, value: &str) -> String {
        let mut rest = value;
        let mut result = String::with_capacity(value.len());
        while let Some((prefix, tail)) = rest.split_once('L') {
            let Some((owner, next)) = tail.split_once(';') else {
                break;
            };
            result.push_str(prefix);
            result.push('L');
            result.push_str(self.class(owner));
            result.push(';');
            rest = next;
        }
        result.push_str(rest);
        result
    }

    fn member<'a>(&'a self, owner: &str, name: &'a str, desc: &str) -> &'a str {
        let table = if desc.starts_with('(') {
            &self.methods
        } else {
            &self.fields
        };
        let key = if name.starts_with("method_") || name.starts_with("field_") {
            format!("{owner}.{name}")
        } else {
            format!("{owner}.{name}{desc}")
        };
        match table.get(&key) {
            Some(&(target, signature)) if self.pool[signature as usize] == desc => {
                &self.pool[target as usize]
            }
            _ => name,
        }
    }

    fn inherited_member<'a>(
        &'a self,
        application: &mut ApplicationNames<'_>,
        superclass: Option<&str>,
        interfaces: &[String],
        name: &'a str,
        desc: &str,
    ) -> &'a str {
        if let Some(parent) = superclass {
            let mapped = self.linked_member(application, parent, name, desc);
            if mapped != name {
                return mapped;
            }
        }
        let mut matches = interfaces
            .iter()
            .map(|owner| self.linked_member(application, owner, name, desc))
            .filter(|candidate| *candidate != name);
        let first = matches.next().unwrap_or(name);
        if matches.any(|candidate| candidate != first) {
            name
        } else {
            first
        }
    }

    fn linked_member<'a>(
        &'a self,
        application: &mut ApplicationNames<'_>,
        owner: &str,
        name: &'a str,
        desc: &str,
    ) -> &'a str {
        if self.classes.contains_key(owner) {
            return self.game_member(owner, name, desc);
        }
        if !name.starts_with("method_") && !name.starts_with("field_") {
            return name;
        }
        let Some(index) = application.index else { return name };
        let class = application.classes.entry(owner.to_owned()).or_insert_with(|| {
            let bytes = index.load_class_bytes(owner)?;
            let class = parse_jvm_class(&bytes).ok()?;
            (class.name == owner).then(|| Rc::new(class))
        }).clone();
        let Some(class) = class else { return name };
        if local_member(&class, name, desc) || !application.visiting.insert(owner.to_owned()) {
            return name;
        }
        let mapped = self.inherited_member(application, class.super_name.as_deref(), &class.interfaces, name, desc);
        application.visiting.remove(owner);
        mapped
    }

    fn game_member<'a>(&'a self, owner: &str, name: &'a str, desc: &str) -> &'a str {
        let direct = self.member(owner, name, desc);
        if direct != name || (!name.starts_with("method_") && !name.starts_with("field_")) {
            return direct;
        }
        static HIERARCHY: OnceLock<HashMap<&str, Vec<&str>>> = OnceLock::new();
        let hierarchy = HIERARCHY.get_or_init(|| {
            include_str!("block_hierarchy_1_21_1.tsv")
                .lines()
                .map(|row| {
                    let mut columns = row.split('\t');
                    let owner = columns.next().expect("stock class name");
                    (owner, columns.filter(|name| !name.is_empty()).collect())
                })
                .collect()
        });
        let Some(&named) = self.classes.get(owner) else {
            return name;
        };
        let mut level = vec![self.pool[named as usize].as_str()];
        let mut visited = HashSet::new();
        while !level.is_empty() {
            let mut next = Vec::new();
            let mut found = None;
            for class in level {
                if !visited.insert(class) {
                    continue;
                }
                if let Some(source) = self.named_classes.get(class) {
                    let value = self.member(source, name, desc);
                    if value != name {
                        if found.is_some_and(|prior| prior != value) {
                            return name;
                        }
                        found = Some(value);
                    }
                }
                if let Some(parents) = hierarchy.get(class) {
                    next.extend(parents.iter().copied())
                }
            }
            if let Some(value) = found {
                return value;
            }
            level = next;
        }
        name
    }

    pub(super) fn link(
        &self,
        class: &mut LoadedClass,
        index: Option<&PlatformClassIndex>,
    ) -> Result<(), ClassLoadError> {
        fn append(cp: &mut Vec<CpEntry>, entry: CpEntry) -> Result<u16, ClassLoadError> {
            let index = u16::try_from(cp.len()).map_err(|_| invalid("linked pool overflow"))?;
            cp.push(entry);
            Ok(index)
        }
        let mut application = ApplicationNames { index, classes: HashMap::new(), visiting: HashSet::new() };
        let cp = Arc::make_mut(&mut class.const_pool);
        let len = cp.len();
        // Resolve owners before mapping Class entries. One NameAndType may
        // be shared by two owners, or its UTF8 may also back a literal.
        for i in 1..len {
            let nat = match cp[i] {
                CpEntry::Fieldref {
                    name_and_type_index,
                    ..
                }
                | CpEntry::Methodref {
                    name_and_type_index,
                    ..
                }
                | CpEntry::InterfaceMethodref {
                    name_and_type_index,
                    ..
                } => name_and_type_index,
                _ => continue,
            };
            let (owner, name, desc) = cp_member_ref(cp, i as u16)?;
            let mapped = if owner == class.name && !self.classes.contains_key(&owner) {
                // The current class may have been defined outside the jar index.
                let declared_here = if desc.starts_with('(') {
                    class.methods.iter().any(|method| {
                        method.name == name
                            && method.descriptor == desc
                            && (method.is_static || method.access_flags & 0x0002 != 0)
                    })
                } else {
                    class
                        .fields
                        .iter()
                        .any(|field| field.name == name && field.descriptor == desc)
                };
                if declared_here {
                    &name
                } else {
                    self.inherited_member(
                        &mut application,
                        class.super_name.as_deref(),
                        &class.interfaces,
                        &name,
                        &desc,
                    )
                }
            } else {
                self.linked_member(&mut application, &owner, &name, &desc)
            };
            if mapped == name {
                continue;
            }
            let CpEntry::NameAndType {
                descriptor_index, ..
            } = cp[usize::from(nat)]
            else {
                return Err(invalid("invalid member type"));
            };
            let name_index = append(cp, CpEntry::Utf8(mapped.to_owned()))?;
            let index = append(
                cp,
                CpEntry::NameAndType {
                    name_index,
                    descriptor_index,
                },
            )?;
            match &mut cp[i] {
                CpEntry::Fieldref {
                    name_and_type_index,
                    ..
                }
                | CpEntry::Methodref {
                    name_and_type_index,
                    ..
                }
                | CpEntry::InterfaceMethodref {
                    name_and_type_index,
                    ..
                } => *name_and_type_index = index,
                _ => unreachable!(),
            }
        }
        for i in 1..cp.len() {
            let (idx, is_class) = match cp[i] {
                CpEntry::Class { name_index } => (name_index, true),
                CpEntry::NameAndType {
                    descriptor_index, ..
                }
                | CpEntry::MethodType { descriptor_index } => (descriptor_index, false),
                _ => continue,
            };
            let old = cp_utf8(cp, idx)?;
            let new = if is_class && !old.starts_with('[') {
                self.class(&old).to_owned()
            } else {
                self.descriptor(&old)
            };
            if new == old {
                continue;
            }
            let index = append(cp, CpEntry::Utf8(new))?;
            match &mut cp[i] {
                CpEntry::Class { name_index } => *name_index = index,
                CpEntry::NameAndType {
                    descriptor_index, ..
                }
                | CpEntry::MethodType { descriptor_index } => *descriptor_index = index,
                _ => unreachable!(),
            }
        }
        for field in &mut class.fields {
            field.descriptor = self.descriptor(&field.descriptor);
        }
        for method in &mut class.methods {
            if !method.is_static && method.access_flags & 0x0002 == 0 {
                method.name = self
                    .inherited_member(
                        &mut application,
                        class.super_name.as_deref(),
                        &class.interfaces,
                        &method.name,
                        &method.descriptor,
                    )
                    .to_owned();
            }
            method.descriptor = self.descriptor(&method.descriptor);
            for handler in Arc::make_mut(&mut method.exception_table) {
                if let Some(name) = &mut handler.catch_type {
                    *name = self.class(name).to_owned();
                }
            }
        }
        for name in class.super_name.iter_mut().chain(&mut class.interfaces) {
            *name = self.class(name).to_owned();
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_and_owner_must_match() {
        let map = Intermediary {
            pool: vec!["api/Thing".into(), "open".into(), "(Lx;)V".into()],
            classes: HashMap::from([("x".into(), 0)]),
            named_classes: HashMap::from([("api/Thing".into(), "x".into())]),
            methods: HashMap::from([("x.method_17".into(), (1, 2))]),
            fields: HashMap::new(),
        };
        assert_eq!(map.member("x", "method_17", "(Lx;)V"), "open");
        assert_eq!(map.member("x", "method_17", "(I)V"), "method_17");
        assert_eq!(map.member("y", "method_17", "(Lx;)V"), "method_17");
        assert_eq!(map.descriptor("([Lx;J)Lx;"), "([Lapi/Thing;J)Lapi/Thing;");
        assert!(Intermediary::decode(b"MMTM\0\0\0\x01\xff\xff\xff\xff").is_err());
    }
}
