# qpw-media

Bibliotecas de Rust para la primera etapa del rediseño de qpwgraph-rs en
**Linux y Windows**. Cada paquete se puede usar por separado. Los tres
compilan sin descargar dependencias y no necesitan un servidor de audio,
una cámara ni una interfaz gráfica para ejecutar las pruebas.

| Paquete | Responsabilidad | Ejemplo |
| --- | --- | --- |
| [qpw-audio](crates/audio/src/lib.rs) | Convertir, remuestrear, enrutar y mezclar PCM. Leer y escribir WAV. | [Mezclar dos archivos](crates/audio/examples/mix.rs) |
| [qpw-video](crates/video/src/lib.rs) | Validar y transformar fotogramas en CPU. Leer y escribir Y4M. | [Reflejar vídeo horizontalmente](crates/video/examples/mirror.rs) |
| [qpw-devices](crates/devices/src/lib.rs) | Enumerar interfaces de audio y nodos de vídeo del sistema. | [Listar dispositivos](crates/devices/examples/devices.rs) |

Audio y vídeo usan únicamente la biblioteca estándar de Rust y prohíben
`unsafe`. La enumeración nativa está aislada en `qpw-devices`. Esta versión
procesa memoria, archivos y flujos de bytes. La apertura de cámaras, la
captura de micrófono y la reproducción en altavoces quedan pendientes.

## Probar en local

Se necesita Rust 1.85 o posterior con el enlazador de la plataforma.
Los comandos son iguales en la terminal de Linux y en PowerShell.

```sh
cargo test --workspace --frozen
cargo run --frozen --example devices
cargo doc --workspace --no-deps --frozen
```

Con archivos propios se pueden probar las rutas completas. Los ejemplos crean
un archivo nuevo y rechazan una ruta de salida que ya exista.

```sh
cargo run --release --frozen --example mix -- voz.wav entrada.wav mezcla.wav
cargo run --release --frozen --example mirror -- entrada.y4m espejo.y4m
```

`mix` acepta dos WAV mono o estéreo con la misma frecuencia. Cada entrada
aporta el 50 % de su amplitud a la salida estéreo de 16 bits. Si una termina
antes, el resto de esa entrada aporta silencio. `mirror` conserva la resolución
y la frecuencia de fotogramas de un Y4M I420 progresivo de 8 bits.

## Usar desde otro proyecto

Para una aplicación que esté en una carpeta hermana de `qpw-media`, añade al
`Cargo.toml` solo los paquetes que use.

```toml
[dependencies]
qpw-audio = { path = "../qpw-media/crates/audio" }
qpw-video = { path = "../qpw-media/crates/video" }
qpw-devices = { path = "../qpw-media/crates/devices" }
```

### Audio

Los bloques contienen muestras `f32` intercaladas. Un cuadro de audio contiene
una muestra por canal. Las capacidades de las colas y los resultados del
remuestreador se expresan en cuadros.

```rust
use qpw_audio::{AudioFormat, Route, Router};

fn main() -> Result<(), qpw_audio::AudioError> {
    let mic = AudioFormat::new(48_000, 1)?;
    let stereo = AudioFormat::new(48_000, 2)?;
    let links = [Route::new(0, 0).with_gain(0.5), Route::new(0, 1)];
    let mut router = Router::new(&[mic], &[stereo, mic], &links)?;

    let mut speakers = [0.0; 4];
    let mut monitor = [0.0; 2];
    let meters = router.process(&[&[0.8, -0.2]], &mut [&mut speakers, &mut monitor])?;
    assert_eq!(speakers, [0.4, 0.4, -0.1, -0.1]);
    assert_eq!(monitor, [0.8, -0.2]);
    assert_eq!(meters[0].peak, 0.4);
    Ok(())
}
```

- `Router` recibe entradas a una frecuencia común. Admite rutas por canal,
  varias salidas por fuente, varias entradas por destino, ganancia y silencio.
  Cada medidor calcula pico y RMS después de la ganancia y antes de la suma.
  Una tabla de rutas inválida deja activa la anterior.
- `PcmFormat` admite U8, I16LE, I24LE, I32LE y F32LE. Los valores no finitos
  pasan a cero. La mezcla conserva amplitudes superiores a uno. La conversión
  a enteros satura al rango representable.
- `LinearResampler` conserva la fase entre bloques. Usa `drain` al final y
  `reset` al saltar a otra posición. La interpolación lineal carece de filtro
  antialias. Antes de reducir la frecuencia, limita el ancho de banda de la
  señal a la mitad de la nueva frecuencia de muestreo.
- `AudioQueue` admite hasta 64 MiB. Al llenarse descarta la parte de la
  entrada que ya no cabe. Si faltan cuadros, completa la lectura con silencio.
- `wav` procesa RIFF/WAVE clásico, PCM entero y flotante de 32 bits. El
  escritor necesita conocer la duración en cuadros al abrir el flujo.
  RF64, WAVE extensible y audio comprimido quedan fuera de esta versión.

### Vídeo

`Frame` toma prestados los bytes del llamador. `Frame::with_strides` acepta
planos consecutivos con relleno al final de cada fila. `Transform::apply`
escribe en un búfer reutilizable sin relleno.

- RGBx, BGRx, RGBA, BGRA, NV12, I420 y YUYV. El color YUV usa BT.601
  de rango limitado. Se admiten hasta 7680 × 4320, 240 fps y 128 MiB por
  fotograma. Las tasas fraccionarias se conservan como fracciones.
- Recorte, reflejo por eje, escala por vecino más próximo y escala de grises.
  La entrada y la salida deben tener la misma frecuencia de fotogramas.
- `FrameQueue` reserva de uno a ocho espacios con un máximo total de 256 MiB
  de píxeles. Descarta primero el fotograma más antiguo. `pop_latest` entrega
  el más reciente y cuenta los omitidos.
- `y4m` acepta I420 progresivo con crominancia centrada, rango limitado y
  píxeles cuadrados o de relación sin especificar.

### Dispositivos

Linux consulta los nodos PCM de ALSA y los nodos V4L2 en sysfs. Una misma
cámara puede exponer varios nodos, incluidos metadatos. Windows consulta las
interfaces presentes mediante Configuration Manager del sistema
(`cfgmgr32`). Las rutas pueden cambiar cuando se reconecta el hardware.
La enumeración no abre los dispositivos ni comprueba permisos de captura.

## Verificación

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --frozen -- -D warnings
cargo test --workspace --release --frozen
cargo tree --workspace --target all --frozen
```

El árbol de dependencias debe mostrar únicamente los tres paquetes locales.
Consulta la [guía de integración con qpwgraph-rs](MIGRATION.md) para conectar
estas bibliotecas al proyecto existente.
