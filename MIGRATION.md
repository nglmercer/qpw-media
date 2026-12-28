# Integración gradual con qpwgraph-rs

[qpwgraph-rs](https://github.com/nglmercer/qpwgraph-rs) consume las bibliotecas
por revisión fija durante la migración. La primera etapa cubre el cálculo de
pico y RMS, el recorte y los reflejos horizontal y vertical. Al comparar
resultados se deben conservar los canales de relleno, el alfa y los tiempos
de presentación originales.

El escalado y la escala de grises necesitan pruebas de paridad adicionales.
El punto de muestreo y el redondeo originales difieren de los de
`qpw_video::Transform`.

| Responsabilidad actual | Punto de entrada en qpw-media | Qué permanece en la aplicación |
| --- | --- | --- |
| Mezclador en `pw-graph-backend/src/router` | `qpw_audio::Router`, `Route`, `Meter` | Traducir los puertos del grafo a índices y gestionar los ciclos de audio |
| Conversión de muestras y frecuencia | `pcm::PcmFormat`, `resample::LinearResampler` | Negociar formatos y compensar la deriva de los relojes físicos |
| Fotogramas y filtros de `pw-graph-video` | `qpw_video::Frame`, `VideoSpec`, `Transform` | Preparar la memoria, ejecutar el trabajo y presentar la imagen |
| Colas y vista previa | `AudioQueue`, `FrameQueue` | Coordinar los hilos, fijar la capacidad y publicar los contadores |
| Inventario de dispositivos | `qpw_devices::list` | Asociar interfaces con nodos y sesiones, resolver permisos y cambios de dispositivo |
| Flujos nativos | `qpw_native::audio`, `camera::Camera`, `display::Display` | Decidir cuándo usar acceso directo y coordinar el ciclo de vida de los hilos |

El acceso directo a PCM no reproduce el grafo de un servidor PipeWire ni
el audio por aplicación de WASAPI. Conservar esas rutas permite mantener
sesiones, enlaces y efectos mientras se prueba el acceso directo.

## Orden de sustitución

1. **Audio en memoria.** Convertir los puertos conectados a rutas. Preparar
   un remuestreador por flujo que cambie de frecuencia y alimentar el mezclador
   con bloques a una frecuencia común. Comparar ambos motores con los mismos
   bloques de prueba, incluyendo entradas cortas y cambios de ruta inválidos.
2. **Vídeo en memoria.** Traducir el formato negociado y los pasos de fila a
   `Frame`. Probar el recorte, el relleno de filas y las conversiones con los
   mismos píxeles. Conservar la marca de presentación al enviar al visor.
3. **Adaptadores de sistema.** Abrir y cerrar flujos fuera del núcleo, en
   módulos separados para Linux y Windows. Verificar permisos, desconexiones,
   cambios de formato, agotamiento de colas y recuperación con equipos reales.
   Mantener la implementación anterior para rutas que requieran efectos,
   ajuste de deriva o dispositivos virtuales durante la transición.
4. **Grafo y aplicación.** Cambiar cada consumidor tras comparar sus resultados.
   La interfaz, la persistencia, MIDI, los controladores y la red tienen ciclos
   de vida propios y quedan fuera de las bibliotecas de procesamiento.

## Límites durante el procesamiento

El propietario de cada flujo reserva los búferes al configurar el formato.
La enumeración de dispositivos, la instalación de tablas de rutas y la E/S
de archivos se ejecutan fuera del callback. Las colas son estructuras de
propietario único. El adaptador debe resolver el intercambio entre hilos.

Si se interrumpe una fuente, vaciar su cola y reiniciar el remuestreador para
evitar que se reproduzcan datos anteriores. Si cambia el formato de vídeo,
crear una cola con el nuevo `VideoSpec` antes de aceptar el siguiente fotograma.

## Validación pendiente en hardware

- En Linux, confirmar las capacidades de cada nodo de vídeo y comprobar
  permisos con una cámara, un micrófono y una salida reales.
- En Windows nativo, cotejar el inventario con las interfaces del sistema
  y comprobar WinMM, Media Foundation y la presentación en GDI.
- Con dos dispositivos físicos, medir la deriva durante una sesión prolongada.
  La relación fija del remuestreador solo corrige frecuencias nominales.
