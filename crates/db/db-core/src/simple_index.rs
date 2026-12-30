//! The simple index: a vector of optional objects addressed by instance
//! number.
//!
//! Port of `libraries/db/include/graphene/db/simple_index.hpp`.
//!
//! `simple_index<T>` is used for objects that are never removed in practice
//! and are only looked up by id: a `std::vector<std::unique_ptr<object>>`
//! where a null pointer is a hole.
//!
//! Deliberate differences:
//!
//! - `insert` and `create` keep the C++ assertions as [`IndexError`] values;
//!   `create` still overwrites an occupied slot, as the C++ does.
//! - `find` keeps the C++ `assert` on the id's space and type (a Rust panic).
//! - `modify` reports a hole or an out-of-range instance as
//!   [`IndexError::NotFound`] instead of dereferencing null.
//! - Iteration is by increasing instance number, skipping holes, which is the
//!   C++ `const_iterator`.

use std::path::Path;

use fc_io::raw_fwd::{Pack, Unpack, MAX_PACK_DEPTH};
use protocol::types::object_id::ObjectIdType;

use crate::index::{Index, IndexError, IndexTypeInfo, OBJECT_VERSION};
use crate::object::{Object, ObjectType};

/// `simple_index<T>`.
pub struct SimpleIndex<T: Object + ObjectType> {
    objects: Vec<Option<T>>,
    next_id: ObjectIdType,
}

impl<T: Object + ObjectType> SimpleIndex<T> {
    /// An empty index whose next id is `space.type.0`.
    pub fn new() -> Self {
        Self {
            objects: Vec::new(),
            next_id: ObjectIdType::new(T::object_space_id(), T::object_type_id(), 0)
                .expect("space and type ids fit an object id"),
        }
    }

    /// The backing vector, holes included.
    pub fn objects(&self) -> &[Option<T>] {
        &self.objects
    }

    /// The number of slots, including holes (the C++ `size()`).
    pub fn size(&self) -> usize {
        self.objects.len()
    }

    /// Iterate the objects, skipping holes, by instance number.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.objects.iter().filter_map(|slot| slot.as_ref())
    }

    /// The object at an instance, if present.
    pub fn at(&self, instance: u64) -> Option<&T> {
        self.objects.get(instance as usize).and_then(|slot| slot.as_ref())
    }
}

impl<T: Object + ObjectType> Default for SimpleIndex<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Object + ObjectType> IndexTypeInfo for SimpleIndex<T> {
    fn space_id() -> u8 {
        T::object_space_id()
    }

    fn type_id() -> u8 {
        T::object_type_id()
    }
}

impl<T> SimpleIndex<T>
where
    T: Object + ObjectType + Default + Unpack + 'static,
{
    pub fn object_space_id(&self) -> u8 {
        T::object_space_id()
    }

    pub fn object_type_id(&self) -> u8 {
        T::object_type_id()
    }

    pub fn get_next_id(&self) -> ObjectIdType {
        self.next_id
    }

    pub fn use_next_id(&mut self) {
        self.next_id.number = self.next_id.number.wrapping_add(1);
    }

    pub fn set_next_id(&mut self, id: ObjectIdType) {
        self.next_id = id;
    }

    pub fn load(&mut self, data: &[u8]) -> Result<ObjectIdType, IndexError> {
        let object: T = fc_io::raw::unpack(data)?;
        let id = object.id();
        self.insert(Box::new(object))?;
        Ok(id)
    }

    pub fn insert(&mut self, obj: Box<dyn Object>) -> Result<ObjectIdType, IndexError> {
        let id = obj.id();
        let object = obj
            .into_any()
            .downcast::<T>()
            .map_err(|_| IndexError::WrongObjectType)?;
        let instance = id.instance() as usize;
        if self.objects.len() <= instance {
            self.objects.resize_with(instance + 1, || None);
        }
        if self.objects[instance].is_some() {
            return Err(IndexError::DuplicateObject(id));
        }
        self.objects[instance] = Some(*object);
        Ok(id)
    }

    pub fn create(
        &mut self,
        constructor: &mut dyn FnMut(&mut dyn Object),
    ) -> Result<ObjectIdType, IndexError> {
        let id = self.get_next_id();
        let instance = id.instance() as usize;
        if self.objects.len() <= instance {
            self.objects.resize_with(instance + 1, || None);
        }
        // The C++ assigns a fresh object over whatever is there.
        self.objects[instance] = Some(T::default());
        let object = self.objects[instance].as_mut().expect("just assigned");
        object.set_id(id);
        constructor(object);
        object.set_id(id);
        self.use_next_id();
        Ok(id)
    }

    pub fn open(
        &mut self,
        path: &Path,
        on_load: &mut dyn FnMut(&dyn Object) -> Result<(), IndexError>,
    ) -> Result<(), IndexError> {
        if !path.exists() {
            return Ok(());
        }
        let bytes = std::fs::read(path)?;
        let mut cursor: &[u8] = &bytes;
        self.next_id = ObjectIdType::unpack(&mut cursor, MAX_PACK_DEPTH)?;
        let version: [u8; 32] = Unpack::unpack(&mut cursor, MAX_PACK_DEPTH)?;
        if version != OBJECT_VERSION {
            return Err(IndexError::IncompatibleVersion);
        }
        while !cursor.is_empty() {
            let blob: Vec<u8> = Unpack::unpack(&mut cursor, MAX_PACK_DEPTH)?;
            let object: T = fc_io::raw::unpack(&blob)?;
            let id = self.insert(Box::new(object))?;
            let object = self.objects[id.instance() as usize]
                .as_ref()
                .expect("just inserted");
            on_load(object)?;
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<(), IndexError> {
        let mut bytes = Vec::new();
        self.next_id.pack(&mut bytes, MAX_PACK_DEPTH)?;
        OBJECT_VERSION.pack(&mut bytes, MAX_PACK_DEPTH)?;
        for object in self.iter() {
            let blob = object.pack()?;
            blob.pack(&mut bytes, MAX_PACK_DEPTH)?;
        }
        std::fs::write(path, bytes)?;
        Ok(())
    }

    pub fn find(&self, id: ObjectIdType) -> Option<&dyn Object> {
        assert_eq!(id.space(), T::object_space_id(), "Space ID mismatch");
        assert_eq!(id.type_(), T::object_type_id(), "Type ID mismatch");
        let instance = id.instance() as usize;
        if instance >= self.objects.len() {
            return None;
        }
        self.objects[instance].as_ref().map(|obj| obj as &dyn Object)
    }

    pub fn get(&self, id: ObjectIdType) -> Result<&dyn Object, IndexError> {
        self.find(id).ok_or(IndexError::NotFound(id))
    }

    pub fn modify(
        &mut self,
        id: ObjectIdType,
        modify: &mut dyn FnMut(&mut dyn Object),
    ) -> Result<(), IndexError> {
        let instance = id.instance() as usize;
        assert!(instance < self.objects.len());
        let object = self.objects[instance]
            .as_mut()
            .ok_or(IndexError::NotFound(id))?;
        modify(object);
        Ok(())
    }

    pub fn remove(&mut self, id: ObjectIdType) -> Result<(), IndexError> {
        let instance = id.instance() as usize;
        if instance >= self.objects.len() || self.objects[instance].is_none() {
            return Err(IndexError::NotFound(id));
        }
        self.objects[instance] = None;
        while self.objects.last().is_some_and(Option::is_none) {
            self.objects.pop();
        }
        Ok(())
    }

    pub fn inspect_all_objects(&self, inspector: &mut dyn FnMut(&dyn Object)) {
        for object in self.iter() {
            inspector(object);
        }
    }

    pub fn object_from_variant(
        &mut self,
        var: &fc_base::variant::Variant,
        obj: &mut dyn Object,
        max_depth: u32,
    ) -> Result<(), IndexError> {
        if !obj.as_any().is::<T>() {
            return Err(IndexError::WrongObjectType);
        }
        let id = obj.id();
        obj.from_variant(var, max_depth)?;
        obj.set_id(id);
        Ok(())
    }

    pub fn object_default(&mut self, obj: &mut dyn Object) -> Result<(), IndexError> {
        if !obj.as_any().is::<T>() {
            return Err(IndexError::WrongObjectType);
        }
        let id = obj.id();
        obj.reset_default();
        obj.set_id(id);
        Ok(())
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::test_support::TestObject;

    fn object(instance: u64, value: u64) -> TestObject {
        let mut object = TestObject::default();
        object.base.id = ObjectIdType::new(1, 2, instance).unwrap();
        object.value = value;
        object
    }

    #[test]
    fn create_find_modify_remove() {
        let mut index = SimpleIndex::<TestObject>::new();
        let id = index
            .create(&mut |obj| {
                let obj = obj.as_any_mut().downcast_mut::<TestObject>().unwrap();
                obj.value = 7;
            })
            .unwrap();
        assert_eq!(id.to_string(), "1.2.0");
        assert_eq!(index.get_next_id().to_string(), "1.2.1");
        assert_eq!(index.find(id).unwrap().as_any().downcast_ref::<TestObject>().unwrap().value, 7);

        index
            .modify(id, &mut |obj| {
                obj.as_any_mut().downcast_mut::<TestObject>().unwrap().value = 9;
            })
            .unwrap();
        assert_eq!(index.at(0).unwrap().value, 9);

        index.remove(id).unwrap();
        assert!(index.find(id).is_none());
        assert_eq!(index.size(), 0, "trailing holes are popped");
    }

    #[test]
    fn insert_rejects_an_occupied_slot() {
        let mut index = SimpleIndex::<TestObject>::new();
        index.insert(Box::new(object(1, 1))).unwrap();
        assert!(matches!(
            index.insert(Box::new(object(1, 2))),
            Err(IndexError::DuplicateObject(_))
        ));
        assert_eq!(index.at(1).unwrap().value, 1);
    }

    #[test]
    fn holes_are_skipped_but_kept() {
        let mut index = SimpleIndex::<TestObject>::new();
        index.insert(Box::new(object(3, 3))).unwrap();
        index.insert(Box::new(object(1, 1))).unwrap();
        assert_eq!(index.size(), 4);
        let values: Vec<_> = index.iter().map(|obj| obj.value).collect();
        assert_eq!(values, vec![1, 3]);

        index.remove(ObjectIdType::new(1, 2, 3).unwrap()).unwrap();
        assert_eq!(index.size(), 2, "the last hole pops");

        let mut visited = Vec::new();
        index.inspect_all_objects(&mut |obj| {
            visited.push(obj.as_any().downcast_ref::<TestObject>().unwrap().value)
        });
        assert_eq!(visited, vec![1]);
    }

    #[test]
    fn create_overwrites_an_occupied_slot_like_the_cpp() {
        let mut index = SimpleIndex::<TestObject>::new();
        index.insert(Box::new(object(0, 5))).unwrap();
        index
            .create(&mut |obj| {
                obj.as_any_mut().downcast_mut::<TestObject>().unwrap().value = 6;
            })
            .unwrap();
        assert_eq!(index.at(0).unwrap().value, 6);
    }

    #[test]
    fn save_and_open_round_trip() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "db-core-simple-index-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("simple.bin");

        let mut index = SimpleIndex::<TestObject>::new();
        index.insert(Box::new(object(0, 10))).unwrap();
        index.insert(Box::new(object(2, 20))).unwrap();
        index.save(&path).unwrap();

        let mut reopened = SimpleIndex::<TestObject>::new();
        let mut loaded = 0;
        reopened
            .open(&path, &mut |_| {
                loaded += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(loaded, 2);
        assert_eq!(reopened.at(0).unwrap().value, 10);
        assert_eq!(reopened.at(1), None);
        assert_eq!(reopened.at(2).unwrap().value, 20);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
