//! Read the MMT VersionMap.Table v1 snapshot once per classpath.
//! Link symbols in parsed classes, leaving string literals and the on-disk jars alone.
use super::{ClassLoadError, CpEntry, LoadedClass, cp_member_ref, cp_utf8, invalid};
use std::collections::HashMap;
use std::io::{self, Read};

type Index = HashMap<String, (u32, u32)>;

pub struct Intermediary {
    pool: Vec<String>,
    classes: HashMap<String, u32>,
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
        Ok(Self {
            pool,
            classes,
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

    pub(super) fn link(&self, class: &mut LoadedClass) -> Result<(), ClassLoadError> {
        fn append(cp: &mut Vec<CpEntry>, entry: CpEntry) -> Result<u16, ClassLoadError> {
            let index = u16::try_from(cp.len()).map_err(|_| invalid("linked pool overflow"))?;
            cp.push(entry);
            Ok(index)
        }
        let cp = &mut class.const_pool;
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
            if !self.classes.contains_key(&owner) {
                continue;
            }
            let mapped = self.member(&owner, &name, &desc);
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
        for name in class.super_name.iter_mut().chain(&mut class.interfaces) {
            *name = self.class(name).to_owned();
        }
        for field in &mut class.fields {
            field.descriptor = self.descriptor(&field.descriptor);
        }
        for method in &mut class.methods {
            method.descriptor = self.descriptor(&method.descriptor);
            for handler in &mut method.exception_table {
                if let Some(name) = &mut handler.catch_type {
                    *name = self.class(name).to_owned();
                }
            }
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
