# db-core

The object database, generic indices, undo database and object identity of
BitShares Core, ported from `libraries/db`.

## Source map

| C++ | Rattle |
|---|---|
| `include/graphene/db/object.hpp` | `src/object.rs` |
| `include/graphene/db/index.hpp`, `index.cpp` | `src/index.rs` |
| `include/graphene/db/generic_index.hpp` | `src/generic_index.rs` |
| `include/graphene/db/simple_index.hpp` | `src/simple_index.rs` |
| `include/graphene/db/undo_database.hpp`, `undo_database.cpp` | `src/undo_database.rs` |
| `include/graphene/db/object_database.hpp`, `object_database.cpp` | `src/object_database.rs` |

## Objects

`object` becomes the object-safe `Object` trait: id access, `clone_object`,
`move_from`, `as_any`/`as_any_mut`/`into_any` (in place of `dynamic_cast`),
`pack`, `from_variant` and `reset_default`. `ObjectBase` holds the id,
`AbstractObject` supplies the typed `get_id()` of
`abstract_object<Derived, Space, Type>`, `ObjectType` carries the static
space/type ids, and `AnnotatedObject`/`HasAnnotations` cover
`annotated_object`. The `impl_object!` macro writes what
`base_abstract_object<Derived>` would inherit.

## Index design

`boost::multi_index` is replaced by `IndexSpec` (a key extractor per index)
plus ordinary collections:

| `boost::multi_index` | db-core | Iteration order |
|---|---|---|
| `ordered_unique` | `OrderedUnique` (`BTreeMap<K, Id>`) | ascending key |
| `ordered_non_unique` | `OrderedNonUnique` (`BTreeMap<K, Vec<Id>>`) | ascending key, insertion order within a key |
| `hashed_unique` | `HashedUnique` (`HashMap<K, Id>`) | unspecified, as boost |
| `hashed_non_unique` | `HashedNonUnique` (`HashMap<K, Vec<Id>>`) | unspecified, as boost |
| `composite_key` | a tuple or a `derive(Ord, Hash)` struct | lexicographic |
| `composite_key_compare` | a custom `Ord` on the key type | as the comparator |
| `member`/`mem_fun` | `IndexSpec::extract` | |
| `tag<by_x>` | the field `by_x` | |

`multi_index!` declares a container:

```rust
multi_index! {
    pub struct AccountIndices for Account {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_name: ordered_unique<String> = ByName,
        by_owner: ordered_non_unique<AccountId> = ByOwner,
    }
}
```

The first index is the primary index: it must be unique and it fixes the
container's iteration order, exactly like the first entry of `indexed_by`.
Every field is public, so `indices.by_name.find(&key)` is the port of
`indices.get<by_name>().find(key)`. Objects are owned once in a
`BTreeMap<ObjectIdType, T>`; each index stores only ids.

`GenericIndex<T, C>` is the port of `generic_index<ObjectType,
MultiIndexType>`, and `SparseIndex<T>` is `sparse_index<T>`. Chain objects
declare their own `IndexSpec` types and `multi_index!` containers in their own
crates.

## Primary index, observers and secondaries

`PrimaryIndex` is `primary_index<DerivedIndex>` together with
`base_primary_index`. It owns one `Box<dyn Index>`, the observers and the
secondary indices (`DirectIndex` included), and keeps the C++ call order:
insert/create, secondary notifications, undo bookkeeping, observers. The C++
`object_database&` back-pointer cannot live inside an object owned by that
database, so the undo calls take `&mut UndoDatabase` from the caller.

`object_database` keeps the 255 x 255 index table, id allocation,
`get_index`/`get_index_type`, `create`/`insert`/`modify`/`remove`,
`add_index`/`add_secondary_index`/`add_observer`, `pop_undo`, and
`open`/`flush`/`wipe`/`close` over `std::path`.

## Undo

`UndoDatabase` keeps the session stack of `UndoState`s:

- `old_values`: the first pre-modification value of each modified object,
- `old_index_next_ids`: each index's next id before its first allocation,
- `new_ids`: objects created in the session,
- `removed`: objects removed in the session (or the saved value of a
  modified-then-removed object).

Undo restores `old_values`, removes `new_ids`, restores next ids, then
reinserts `removed` - in that order, as the C++. Removing a not-yet-committed
object erases it from `new_ids`, so undo does not try to remove it again.
Merge implements the C++ composition matrix. `pop_commit` applies a committed
state when no session is open.

The C++ `session` undoes in its destructor; a Rust token cannot borrow the
database for that long, so `Session` is an explicit token finished with
`commit`, `undo` or `merge`. It is `#[must_use]`, and dropping it unfinished
does not undo.

## Deliberate differences

- `insert`/`create` return the new `ObjectIdType` instead of `const object&`.
- `remove` takes an id; `modify` takes an id and a typed callback.
- C++ `assert`/`FC_ASSERT` become `IndexError` values (or Rust panics where
  the C++ assert is a programming error, such as `simple_index::find`'s
  space/type check).
- `modify` is transactional: a callback panic or an index-constraint failure
  leaves the object unchanged. The C++ restores the element on a constraint
  failure but leaves it modified when the callback throws ("object may be
  corrupted").
- A modify callback that changes the object id is rejected with
  `IndexError::IdChanged`; the C++ primary index would relocate it while
  `direct_index` asserts.
- Nested `modify` calls (a callback that modifies another object through the
  same database) cannot be expressed with a `&mut` callback in Rust; do them
  sequentially or through a re-entrant handle added later.
- `object_database::flush` saves indices sequentially instead of with
  `fc::do_parallel`. The layout and the rename sequence are the same.
- `undo_state` maps are `BTreeMap`/`BTreeSet` for determinism; the C++
  `unordered_*` order is unspecified.
- `get_object_version()` is the constant `OBJECT_VERSION`
  (`sha256("1.0")`), so the crate needs no crypto dependency.

## Deferred

- The `fc::path`/`fc::file_mapping` details of `open`/`flush` (locking is
  represented by the `lock` directory, as in the C++).
- `fc::variant` reflection (`FC_REFLECT`) for concrete chain objects: they
  implement `ToVariant`/`FromVariant`/`Pack`/`Unpack` in their own crates.
- `fc::flat_map` for annotations: `BTreeMap` has the same ordered-map
  semantics.
