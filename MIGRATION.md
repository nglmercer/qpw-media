# Integración con qpwgraph-rs

La rama de integración de [qpwgraph-rs](https://github.com/nglmercer/qpwgraph-rs)
fija los diez paquetes a la misma revisión Git. Los cambios de API deben
actualizarse juntos en el manifiesto del espacio de trabajo y en Cargo.lock.

| Área | API compartida | Responsabilidad de qpwgraph-rs |
| --- | --- | --- |
| Señal de audio | `dsp`, `Meter`, `VariableResampler` | Suministrar los bloques, niveles y formatos negociados |
| Intercambio entre hilos | `sample_ring` | Asignar cada extremo, gestionar pérdidas y rellenar silencios |
| Formatos y grabación | `pcm`, `wav` | Negociar formatos y elegir archivos |
| Vídeo | `VideoSpec`, `FrameBuffer`, `Transform::apply_with` | Conservar tiempos, elegir redondeo y muestreo, presentar miniaturas |
| Colas | `FrameChannel`, `Latest` | Seleccionar capacidad y coordinar productores y consumidores |
| Inventario | `qpw_devices::list` | Proyectar los dispositivos en el grafo y detectar desconexiones |
| Flujos | `qpw_native::audio`, `Camera`, `Display` | Abrir y cerrar los trabajadores de cada enlace |
| MIDI | `qpw_midi::Native`, `Patchbay`, `Snapshot` | Conservar espacios de nombres, posiciones y enlaces visibles |
| Motor | `qpw_router::Matrix` | Agrupar rutas y entregar el nivel de llenado de cada salida |
| Ejecución | `qpw_runtime::Worker`, `Cadence` | Elegir dispositivos y atender errores fuera del ciclo |
| Efectos | `qpw_effects::process_guarded`, `qpw_dsp` | Preparar plugins y administrar parámetros, WASM y modelos |
| Grabación | `qpw_recording::RecorderWriter` | Decidir cuándo iniciar, guardar o recuperar una toma |

## Uso en el grafo

El procesamiento compartido se usa también en el modo habitual con PipeWire
o Core Audio. Esos servicios mantienen las sesiones por aplicación, los
dispositivos virtuales y las demás funciones específicas de cada sistema.

El modo `--native-media` de la aplicación y del servicio de interfaz permite
enlazar dispositivos directamente. Cada fuente de audio se lee una vez por
bloque aunque esté conectada a varias salidas. Cada salida recibe una mezcla.
Las cámaras se conectan al destino de vista previa. El inventario y los
medidores por sí solos no inician ninguna captura.

El adaptador MIDI se usa tanto con las sesiones habituales como con
`--native-media`. Una entrada de la computadora es una fuente del grafo.
Las dos direcciones de un puerto ALSA dúplex tienen identificadores distintos.
Una suscripción de solo lectura sigue visible. Al actualizar el inventario,
el grafo conserva los enlaces por pareja de puertos y las posiciones por nodo.

## Validación

Las pruebas de la biblioteca generan mensajes MIDI, muestras y fotogramas en memoria.
Los simuladores de Linux interceptan las llamadas del núcleo en ejecutables
de prueba aislados. El grafo proporciona un inventario y trabajadores
simulados que usan el enrutador y las colas de producción.

La validación física queda pendiente. Conviene medir la deriva durante una
sesión prolongada, la latencia, los permisos, los formatos disponibles y el
comportamiento ante ocupación o desconexión en ambos sistemas.
