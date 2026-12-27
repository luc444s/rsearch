# rsearch

Motor nativo de búsqueda fuzzy recursiva en Rust, sin dependencias externas,
sin Tokio, sin daemon y sin procesos externos (`fzf`, `find`, etc.).

Proyecto independiente extraído de `rfiles` para poder reutilizarlo desde
cualquier aplicación. `rfiles` lo consume como dependencia y aporta la barra de
búsqueda en su interfaz Wayland.

## Componentes

- `FuzzyMatcher`: puntuación fuzzy determinista con máscaras ASCII de 64 bits,
  buffers reutilizables, ruta rápida ASCII, soporte Unicode y cero asignaciones
  por candidato. `match_indices` se usa solo para resaltar filas visibles.
- `SearchEngine`: resultados ordenados compactos (`Ranked { index, score }`),
  filtrado incremental cuando la consulta extiende la anterior, ordenamiento
  parcial de los `512` mejores manteniendo todas las coincidencias y variantes
  cancelables con `AtomicBool`.
- `RecursiveCorpus`: recorrido iterativo de disco sin leer metadatos. Las rutas
  relativas crudas viven en un arena de bloques de 1 MiB con entradas de 8
  bytes (offset `u32`, longitud `u16`, flags `u16`); el texto lossy solo se
  guarda aparte para nombres no UTF-8. No sigue enlaces simbólicos a
  directorios para evitar ciclos.
- `worker`: como máximo un hilo de trabajo activo, creado bajo demanda y
  terminado al vaciar la cola. Los trabajos cancelados en cola se descartan y
  no hay hilo residente cuando no se busca.
- `GlobalIndex`: punto de extensión para un futuro índice global persistente
  con `mmap`; en esta fase no se crea ni mantiene ningún índice global en
  disco.

## Uso

```toml
[dependencies]
rsearch = { git = "https://github.com/luc444s/rsearch" }
```

Para desarrollo local también se puede usar `rsearch = { path = "../rsearch" }`.

```rust
use rsearch::{FuzzyMatcher, SearchEngine};

let mut engine = SearchEngine::new();
let items = ["Document_001.txt", "Folder_Project_Assets", "notes.md"];
let ranked = engine.search_indexed("doc", items.len(), |matcher, i| {
    matcher.score(items[i])
});
```

## Pruebas

```sh
cargo test
cargo run --release --example search_bench -- 1000 10000
```

Ver [docs/search.md](docs/search.md) y
[docs/search-benchmarks.md](docs/search-benchmarks.md).

## Licencia

MIT.
