# rsearch — mediciones reales (2026-12-26)

No se presentan objetivos como resultados. Los valores siguientes son
mediciones reales de este entorno; los objetivos experimentales solo se citan
al final para comparar.

## Entorno y configuración

- Host: Debian GNU/Linux 13 (trixie), kernel `6.6.118-4k`, arquitectura
  **aarch64** (ARM64), CPU ARM Cortex-A720/Cortex-X4, 8 CPUs lógicas, 7.4 GiB
  de RAM, sesión Wayland (`WAYLAND_DISPLAY=wayland-0`), Rust `1.100.1` /
  Cargo `1.100.1`.
- Compilación: `cargo build --release` y
  `cargo run --release --example search_bench`. El `Cargo.toml` de rsearch no
  define un perfil `[profile.release]` propio, así que se usó el perfil release
  por defecto de Cargo (`opt-level=3`, sin LTO, sin `strip`). Para comparar
  además se copió el binario y se ejecutó `strip` manualmente.
- Antes = checkout de `rfiles` `2f6ec48` sin buscador; después = esta
  implementación, ahora extraída como proyecto independiente `rsearch`.
- Consultas: `doc` (coincidencia amplia; 1.000.000 de 1.000.000 de
  candidatos), `00042` (coincidencia estrecha; 55 coincidencias en 1.000.000) y
  `dcmt` (subsecuencia; 900.000 coincidencias en 1.000.000). Los candidatos
  previamente cargados son nombres deterministas del tipo
  `Document_000000.txt`, `Folder_000000_Project_Assets` y variantes largas.
- Los conjuntos de árbol recursivo contienen los archivos pedidos más un
  directorio por cada 1.000 archivos (`1.001`, `10.010`, `100.100`,
  `1.001.000` entradas totales), en `/var/tmp/rsearch-bench`.

## Tamaño de binario

| Binario | Antes (bytes) | Después (bytes) | Diferencia |
|---|---:|---:|---:|
| Sin strip | 2.459.216 | 2.635.776 | +176.560 (+7,18 %) |
| Con `strip` manual | 1.643.360 | 1.774.432 | +131.072 (+7,98 %) |

El ejemplo de benchmark independiente `target/release/examples/search_bench`
mide 636.840 bytes (incluye el asignador contador y el generador de datos).

## RSS, PSS, PSS_Anon, PSS_Shmem, CPU e hilos en reposo

`rfiles` se abrió sobre `/tmp/opencode/rfiles-bench/1000` en la sesión Wayland,
se esperó 2 s, se leyó `/proc/$pid/smaps_rollup` y `/proc/$pid/status`, y se
volvió a muestrear 5 s después. Los ticks de CPU se calcularon con
`utime+stime` de `/proc/$pid/stat` y los cambios de contexto con
`voluntary_ctxt_switches+nonvoluntary_ctxt_switches`. Se muestran medianas de
tres ejecuciones consecutivas (snapshots únicos; el compositor y la sesión
pueden variar la memoria compartida).

| Medición | Antes | Después |
|---|---:|---:|
| RSS | 8.236 KiB | 8.304 KiB |
| PSS | 4.484 KiB | 4.552 KiB |
| PSS_Anon | 456 KiB | 456 KiB |
| PSS_Shmem | 4.022 KiB | 3.118 KiB |
| Hilos en reposo | 1 | 1 |
| CPU en reposo (ticks en 5 s) | 0 | 0 |
| Cambios de contexto en 5 s | 0 | 0 |

`Pss_Shmem` fluctúa entre ejecuciones por los buffers SHM del compositor (se
observaron valores entre ~3,1 y ~7,2 MiB en la misma sesión); no se atribuye esa
diferencia al buscador. En la última tanda de tres ejecuciones los ticks de CPU
en reposo fueron 0–2 antes y 0–1 después (mediana 0), con un caso aislado de
cambios de contexto atribuible a actividad de la sesión; el código no crea
temporizadores ni polling periódico. El hilo de trabajo solo existe mientras
hay una búsqueda recursiva/filtrado en curso y termina al completar o cancelar;
en reposo no hay hilos adicionales.

## Candidatos previamente cargados: latencia por consulta

Metodología: `examples/search_bench.rs` construye los nombres en memoria antes
de medir; `search_warm` es una búsqueda completa no incremental con un
`SearchEngine` ya calentado (incluye puntuación fuzzy, recopilación de
resultados, ordenamiento parcial de los 512 mejores); `score+first` es solo el
bucle `FuzzyMatcher::score` sin vector de resultados; `incremental` fuerza una
extensión de consulta (se elimina la última letra y se vuelve a buscar la
consulta pedida); `sort_full` y `sort_partial` separan el ordenamiento completo
y el parcial sobre el mismo conjunto de coincidencias ya puntuadas;
`render16_hl` mide el resaltado (`match_indices`) de 16 filas visibles.
Tiempos en microsegundos (µs), una ejecución; no son promedios estadísticos.

Consulta `doc`:

| Entradas | `score+first` µs | 1er match µs | `search_cold` µs | `search_warm` µs | `incremental` µs | `sort_full` µs | `sort_partial` µs | `render16_hl` µs | allocs warm |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1.000 | 38 | 0 | 45 | 39 | 48 | 12 | 2 | 0,1 | 0 |
| 10.000 | 365 | 0 | 502 | 408 | 460 | 133 | 23 | 0,1 | 0 |
| 100.000 | 4.167 | 0 | 4.681 | 4.348 | 4.990 | 1.496 | 170 | 0,1 | 0 |
| 1.000.000 | 41.899 | 1 | 49.931 | 46.125 | 54.947 | 20.899 | 2.568 | 0,2 | 0 |

Consulta `00042`:

| Entradas | `score+first` µs | 1er match µs | `search_cold` µs | `search_warm` µs | `sort_full` µs | `sort_partial` µs | `render16_hl` µs | allocs warm |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1.000 | 54 | 4 | 54 | 52 | 0 | 0 | 0,4 | 0 |
| 10.000 | 485 | 3 | 483 | 481 | 1 | 0 | 0,4 | 0 |
| 100.000 | 4.302 | 4 | 4.274 | 4.233 | 1 | 0 | 0,4 | 0 |
| 1.000.000 | 39.418 | 8 | 39.525 | 38.915 | 2 | 0 | 0,5 | 0 |

Memoria pico de proceso durante estas pasadas (incluye nombres en memoria):

| Entradas | VmHWM (KiB) |
|---:|---:|
| 1.000 | 1.028 |
| 10.000 | 2.604 |
| 100.000 | 16.452 |
| 1.000.000 | 155.272 |

Asignaciones durante el filtrado: en las pasadas `search_warm` el asignador
contador registró **0 llamadas y 0 bytes** tras calentar los buffers del motor
(el matcher y el vector de resultados reutilizan su capacidad). En frío, las
asignaciones son las del crecimiento geométrico del vector de resultados, no
por candidato (ver la tabla de árbol siguiente).

## Búsqueda recursiva: disco, puntuación, ordenamiento y renderizado

Comando: `examples/search_bench --tree /var/tmp/rsearch-bench/N doc`.
`scan_us` es el recorrido real de disco (`RecursiveCorpus::scan`, sin leer
metadatos); `score_only_us` es el bucle fuzzy sobre el corpus; `first_match_us`
es el tiempo hasta encontrar la primera coincidencia durante ese bucle;
`score_rank_us` incluye puntuación y ordenamiento parcial; `total_us = scan_us
+ score_rank_us` (es el tiempo hasta que la búsqueda recursiva estaría
disponible en la UI con el protocolo de trabajo actual); `render16_us` es el
resaltado de 16 filas visibles; `filter_alloc_calls/bytes` cuenta las
asignaciones del motor durante `score_rank` en frío.

| Archivos (+dirs) | Recorrido disco µs | Puntuación µs | 1er match µs | Puntuación+orden µs | Total µs | Render 16 µs | Allocs filtro | Bytes filtro | VmHWM KiB |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1.000 (1.001) | 1.421 | 51 | 1 | 58 | 1.479 | 0,6 | 13 | 16.472 | 1.040 |
| 10.000 (10.010) | 12.801 | 522 | 1 | 589 | 13.390 | 0,7 | 17 | 262.232 | 1.640 |
| 100.000 (100.100) | 37.939 | 5.646 | 3 | 6.103 | 44.042 | 0,7 | 20 | 2.097.240 | 6.220 |
| 1.000.000 (1.001.000) | 384.637 | 55.836 | 22 | 60.024 | 444.660 | 2,5 | 23 | 16.777.304 | 52.224 |

El corpus recursivo guarda las rutas relativas crudas en un arena de bloques de
1 MiB con entradas compactas de 8 bytes (offset `u32`, longitud `u16`, flags
`u16`), en lugar de un `OsString`/`Option<String>` con asignación propia por
archivo. Con ello el pico de RSS para 1.001.000 entradas bajó de ~119 MiB a
~51 MiB y el recorrido de disco también se redujo al evitar millones de
asignaciones. El coste de recorrido sigue dominando la búsqueda recursiva en
frío; la puntuación fuzzy es una fracción pequeña. En la UI solo existe el modo
recursivo; la tabla de candidatos precargados mide el motor `rsearch` de forma
aislada.

## Reproducción y limitaciones

```sh
# Candidatos en memoria: 1k, 10k, 100k, 1M
cargo run --release --example search_bench -- 1000 10000 100000 1000000

# Árbol real para recorrido recursivo
python3 benchmarks/generate_search.py /var/tmp/rsearch-bench 1000 10000 100000 1000000
for n in 1000 10000 100000 1000000; do
  cargo run --release --example search_bench -- --tree /var/tmp/rsearch-bench/$n doc
done
```

Los tiempos son de una sola ejecución en un host compartido; no incluyen el
coste del compositor. La memoria de proceso y el renderizado de texto real
dependen del tema, escala y compositor. `render16_hl` mide el resaltado de
coincidencias de 16 filas visibles, no la rasterización completa de píxeles.
Los objetivos experimentales de la especificación (10.000 < 1 ms, 100.000 < 10 ms,
1.000.000 < 100 ms para candidatos precargados, y cero CPU periódica en reposo)
se cumplieron en estas mediciones concretas: 408 µs / 4.348 µs / 46.125 µs para
`doc` con `search_warm`, y 0 ticks de mediana en 5 s en reposo; se documentan como
observaciones de esta ejecución, no como garantías universales.
