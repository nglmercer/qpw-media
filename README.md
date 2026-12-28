# qpw-media

Bibliotecas de Rust para qpwgraph-rs en
**Linux y Windows**. Los diez paquetes
compilan sin descargar dependencias y no necesitan un servidor de audio,
una cámara ni una interfaz gráfica para ejecutar las pruebas predeterminadas.

| Paquete | Responsabilidad | Ejemplo |
| --- | --- | --- |
| [qpw-audio](crates/audio/src/lib.rs) | Convertir, remuestrear, enrutar y mezclar PCM. Leer y escribir WAV. | [Mezclar dos archivos](crates/audio/examples/mix.rs) |
| [qpw-video](crates/video/src/lib.rs) | Validar y transformar fotogramas en CPU. Leer y escribir Y4M. | [Reflejar vídeo horizontalmente](crates/video/examples/mirror.rs) |
| [qpw-midi](crates/midi/src/lib.rs) | Enumerar puertos, conectarlos y procesar mensajes MIDI 1.0. | [Distribución en memoria](crates/midi/tests/loopback.rs) |
| [qpw-devices](crates/devices/src/lib.rs) | Enumerar interfaces de audio y nodos de vídeo del sistema. | [Listar dispositivos](crates/devices/examples/devices.rs) |
| [qpw-native](crates/native/src/lib.rs) | Capturar audio y vídeo, reproducir PCM y mostrar fotogramas. | [Flujos en vivo](crates/native/examples/live.rs) |
| [qpw-router](crates/router/src/lib.rs) | Distribuir y mezclar PCM entre salidas con relojes independientes. | [Matriz de mezcla](crates/router/src/tests.rs) |
| [qpw-runtime](crates/runtime/src/lib.rs) | Abrir, cancelar y cerrar flujos. Medir plazos de procesamiento. | [Reloj y recuperación](crates/runtime/src/tests.rs) |
| [qpw-dsp](crates/dsp/src/lib.rs) | Ganancia, ecualización, filtros, compresión, limitador y puerta de ruido. | [Señales sintéticas](crates/dsp/tests/signal.rs) |
| [qpw-effects](crates/effects/src/lib.rs) | Ejecutar procesadores con bypass y recuperar el audio ante fallos. | [Fallos simulados](crates/effects/tests/guard.rs) |
| [qpw-recording](crates/recording/src/lib.rs) | Escribir WAV en segundo plano y recuperar tomas interrumpidas. | [Grabación](crates/recording/tests/takes.rs) |

Los núcleos de audio y vídeo usan la biblioteca estándar de Rust y prohíben
`unsafe`. Los adaptadores de sistema se concentran en `qpw-devices`,
`qpw-midi` y `qpw-native`. Solo hay dependencias entre paquetes de este repositorio.
La licencia es [MIT](LICENSE).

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

## MIDI

`Patchbay::new(Native::open()?)` consulta los puertos del sistema.
Usa `view()` para verlos y `refresh()` para detectar cambios. Pasa una
`Route` con los identificadores de origen y destino a `connect` o
`disconnect`. El sistema entrega los eventos de las rutas nativas.

- En Linux se usa el secuenciador ALSA mediante `/dev/snd/seq` e
  `ioctl`, sin libasound. Las suscripciones entre otros clientes pueden
  persistir al cerrar la sesión. Los puertos dúplex aparecen en ambos sentidos.
- En Windows se usa WinMM. Solo se muestran los enlaces de la sesión,
  que se liberan al cerrarla. Si varios dispositivos idénticos carecen
  de ruta de interfaz, su orden de enumeración determina su identidad.

Para flujos de bytes, `message::Decoder` y `message::Encoder` admiten
estado acumulado (*running status*), eventos de tiempo real intercalados y
SysEx con memoria acotada por el llamador. Cada flujo necesita su propio estado.
`cargo test -p qpw-midi --frozen` usa únicamente mensajes y dispositivos simulados.

## Captura y reproducción en tiempo real

Los adaptadores nativos se compilan para x86-64 y ARM64 de 64 bits. Usan
las interfaces del sistema directamente.

| Operación | Linux | Windows |
| --- | --- | --- |
| Captura y reproducción de audio | Dispositivos PCM del kernel ALSA | WinMM con tres bloques reutilizables de PCM de 16 bits |
| Captura de cámara | V4L2 con `mmap` | Media Foundation con lector síncrono |
| Reproducción de vídeo | X11 local o XWayland mediante socket Unix | Ventana Win32 y GDI |

El patrón de vídeo dura tres segundos y no abre dispositivos de captura.

```sh
cargo run --release --frozen --example live -- pattern
```

Los siguientes comandos activan los dispositivos elegidos. `camera` muestra
una vista previa hasta cerrar la ventana. `record-stereo` y `record-mono`
graban cinco segundos a 48 kHz en un archivo nuevo. El reproductor de audio
solicita el formato del WAV y completa el último bloque con silencio.

```sh
cargo run --release --frozen --example live -- camera
cargo run --release --frozen --example live -- record-stereo captura.wav
cargo run --release --frozen --example live -- play-audio captura.wav
cargo run --release --frozen --example live -- play-video entrada.y4m
```

En Linux, añade la ruta del dispositivo como último argumento, por ejemplo
`camera /dev/video0` o `record-mono voz.wav /dev/snd/pcmC2D0c`. Por defecto
se usa `/dev/video0` y el primer dispositivo PCM compatible y disponible.
Un servidor de sonido puede tener ocupado el dispositivo. La cámara requiere
captura progresiva sin comprimir en un único búfer V4L2 y una frecuencia
informada por el controlador. La ventana requiere `DISPLAY` local con
TrueColor de 24 bits. Para escritorios Wayland se necesita XWayland.

En Windows, el selector de audio acepta un índice WinMM o una ruta de
interfaz compatible y por defecto usa el dispositivo del sistema. La cámara
acepta una ruta o el índice de vídeo de `qpw-devices`. Se elige el modo
compatible más cercano. MJPEG requiere un decodificador de Media Foundation
del sistema. El audio admite mono o estéreo.

### Contrato de los flujos

- Abre cada flujo en el hilo que lo usará. Las llamadas de lectura y escritura
  son síncronas y pueden esperar. Evita ejecutarlas en el hilo de la interfaz.
- `audio::Capture::read` y `audio::Playback::write` procesan bloques completos
  de `f32` intercalado. El tamaño del búfer es cuadros por bloque × canales.
  Llama a `drain` para reproducir la cola antes de cerrar. El tiempo de espera
  para un bloque es de dos segundos y para vaciar la cola de cinco.
- Consulta `camera::Camera::spec` tras abrir la cámara. Reserva una vez
  `spec.frame_bytes()` para `read`. En Linux la espera de cámara es de dos
  segundos. En Windows la controla el lector síncrono del sistema. Ante un
  cambio de formato o desconexión, vuelve a abrir y renegocia.
- `display::Display::show` presenta un fotograma y devuelve `false` al cerrar
  la ventana. El ejemplo usa la cadencia de la cámara o el reloj del archivo.
  La API trabaja por flujo y no sincroniza automáticamente audio y vídeo.

## Usar desde otro proyecto

Para una aplicación que esté en una carpeta hermana de `qpw-media`, añade al
`Cargo.toml` solo los paquetes que use.

```toml
[dependencies]
qpw-audio = { path = "../qpw-media/crates/audio" }
qpw-video = { path = "../qpw-media/crates/video" }
qpw-midi = { path = "../qpw-media/crates/midi" }
qpw-devices = { path = "../qpw-media/crates/devices" }
qpw-native = { path = "../qpw-media/crates/native" }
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

## Medir el rendimiento sin dispositivos

`cargo run --release --frozen --example stress -- 2000` procesa ocho entradas
estéreo de 480 fotogramas con ecualización, las mezcla a 48 y 44,1 kHz y
compone una capa RGBA sobre un lienzo de 1080p cada diez iteraciones de prueba.
Informa de los percentiles 50 y 99, el máximo, los ciclos que excedieron
10 ms de audio o 33,3 ms de vídeo y el tiempo total de CPU del hilo.
El ejemplo ejecuta las dos cargas por separado a máxima velocidad.
Los tiempos incluyen la carga del equipo y excluyen dispositivos y ventanas.

## Verificación

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --frozen -- -D warnings
cargo test --workspace --release --frozen
cargo tree --workspace --target all --frozen
```

El árbol de dependencias debe mostrar únicamente los diez paquetes locales.
En Linux, `tools/linux-tests/run.sh` simula las respuestas de ALSA y V4L2
con las cabeceras del kernel, un compilador C y el enlazador del sistema.
Este código de prueba no forma parte de las bibliotecas. Para verificar
la ventana sin usar la pantalla del escritorio se puede ejecutar
`xvfb-run -a cargo test --frozen -p qpw-native present_and_read_back -- --ignored`.

Las pruebas sintéticas verifican formatos, transferencias, recuperación de
errores y píxeles. Quedan por medir la latencia, la deriva, los permisos y las
desconexiones en equipos físicos.
Consulta la [guía de integración con qpwgraph-rs](MIGRATION.md) para conectar
estas bibliotecas al proyecto existente.
