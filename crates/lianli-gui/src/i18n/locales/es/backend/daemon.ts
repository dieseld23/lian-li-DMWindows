import type en from "../../en/backend/daemon";

const messages: typeof en = {
  request: {
    invalid: "solicitud no válida: {error}",
    notAuthorized: "La solicitud no fue autorizada",
    nestedGuarded: "No se admiten solicitudes protegidas anidadas",
    incompatibleClient:
      "Los cambios requieren un cliente compatible. Actualiza la interfaz/cliente y el daemon juntos y luego reinicia correctamente el daemon seleccionado.",
    daemonChanged: "El daemon cambió o la versión de IPC es incompatible. Actualiza antes de aplicar cambios.",
    stoppedBeforeApply:
      "El daemon se detuvo antes de aplicar la solicitud. Es posible que los cambios estén guardados. Vuelve a conectarte y comprueba la configuración antes de reintentar.",
    serviceNotRunning: "El servicio del daemon no está en ejecución",
    serviceUnavailable: "el servicio del daemon no está en ejecución",
    durationNotPositive: "La duración debe ser positiva",
    deviceNotFound: "dispositivo no encontrado: {device}",
  },
  serviceStop: {
    credentialsRequired: "Para detener el servicio se requieren credenciales autenticadas del proceso solicitante",
    wrongAccount: "Solo la cuenta del propio daemon puede detener su servicio mediante IPC",
    invalidInvocation: "La invocación del servicio debe ser un ID hexadecimal de 32 caracteres distinto de cero",
    otherInvocation: "El daemon no pertenece a esta invocación del servicio. No se detuvo",
    signalFailed: "No se puede solicitar un cierre normal: {error}",
  },
  sensors: {
    tooManyCategories: "Se pueden sugerir como máximo {limit} categorías de sensores a la vez",
  },
  config: {
    notLoaded: "no hay configuración cargada",
    writeFailed: "no se pudo escribir la configuración: {error}",
    pumpSyncUnsupported: "{device} no admite sincronización de la bomba con la placa base",
    fanSyncUnsupported: "{device} no admite sincronización de ventiladores con la placa base",
  },
  fan: {
    invalidQuantities:
      "Cantidades de ventiladores ENE no válidas para {serial}: los puertos deben estar entre 0 y 3 y las cantidades entre 0 y {max}",
    quantityUnconfirmed:
      "No se confirmó el cambio de cantidad de ventiladores y aún podría completarse. Actualiza el estado del dispositivo antes de reintentar.",
    quantityStartupBusy:
      "Espera a que termine la carga de la imagen de inicio antes de cambiar la cantidad de ventiladores",
    invalidPort: "Puerto de ventilador no válido",
    controllerUnavailable: "El controlador de ventiladores no está disponible",
    quantityNotSaved: "Se aplicó la cantidad de ventiladores, pero no se pudo guardar: {error}",
  },
  rgb: {
    controllerMissing: "Controlador RGB no inicializado",
    invalidConfig: "Configuración RGB no válida: {error}",
    effectFailed: "Error del efecto RGB: {error}",
    previewFailed: "Error en la vista previa de RGB: {error}",
    directFailed: "Error de RGB directo: {error}",
    framesFailed: "Error de fotogramas RGB: {error}",
    mbSyncFailed: "Error de sincronización RGB con la placa base: {error}",
    fanDirectionFailed: "Error de dirección del ventilador: {error}",
    zoneNotFound: "no se encontró la zona {zone} en el dispositivo {device}",
    ledIndexOutOfRange: "Índice de LED {index} fuera de rango (la zona tiene {count} LED)",
  },
  presets: {
    deviceNotFound: "dispositivo {device} no encontrado",
    notFound: "no se encontró el preajuste '{name}' para {device}",
    applyZoneFailed: "no se pudo aplicar la zona {zone} del preajuste: {error}",
    writeFailed: "no se pudieron escribir los preajustes: {error}",
  },
  profiles: {
    invalidName:
      "El nombre del perfil debe ser un único nombre de archivo, sin separadores de ruta y de como máximo 250 bytes",
    notFound: "perfil '{name}' no encontrado",
    writeFailed: "no se pudo escribir el perfil: {error}",
    deleteFailed: "no se pudo eliminar el perfil: {error}",
  },
  templates: {
    writeFailed: "no se pudieron escribir las plantillas: {error}",
    copySaveRunning: "Ya se están guardando plantillas copiadas. Reintenta en breve",
    copySaveStartFailed: "No se pudo iniciar el guardado de plantillas copiadas: {error}",
    copySaveUnconfirmed:
      "No se confirmó el guardado de plantillas copiadas y aún podría completarse. Revisa las plantillas antes de reintentar",
    reloadUnconfirmed:
      "Se guardaron las plantillas, pero no se confirmó su recarga. Vuelve a conectarte y revisa la configuración",
    tooManyCopies: "Demasiadas plantillas en la selección copiada",
    duplicateCopyIds: "Los ID de las plantillas copiadas deben ser únicos",
    changedSinceCopy: "La plantilla '{id}' cambió. Vuelve a cargarla y revísala antes de guardar las rutas copiadas.",
  },
  theme3d: {
    importOwnerOnly: "Solo la cuenta que ejecuta este daemon puede importar temas 3D. Impórtalos con el servicio de usuario y luego cambia de servicio.",
    importPathInvalid: "Elige una ruta absoluta para la carpeta de temas",
    importStopping: "El daemon se está deteniendo. La importación de temas 3D no está disponible",
    importRunning: "Ya hay una importación de temas 3D en curso. Espera a que termine.",
    importFailed: "No se pudieron importar los temas 3D. {error}",
  },
  catalog: {
    inspectionRunning: "Ya se está revisando el almacenamiento multimedia. Reintenta en breve",
    inventoryIncomplete: "Inventario de almacenamiento multimedia incompleto: {error}",
    inspectionStartFailed: "No se pudo revisar el almacenamiento multimedia: {error}",
    inspectionTimedOut:
      "La revisión multimedia agotó el tiempo de espera. La limpieza sigue deshabilitada. Comprueba el acceso al almacenamiento y reintenta.",
    idTooLong: "El ID de la plantilla del catálogo supera los 128 bytes",
    stopping: "El daemon se está deteniendo. La instalación del catálogo no está disponible",
    alreadyRunning: "Ya hay una instalación del catálogo en curso. Comprueba su estado antes de reintentar.",
    startFailed: "No se pudo iniciar la instalación del catálogo: {error}",
    workerStopped:
      "El proceso del catálogo se detuvo inesperadamente. Vuelve a cargar las plantillas antes de reintentar. La publicación podría haberse completado.",
    cancelledShutdown: "Instalación del catálogo cancelada durante el cierre del daemon",
    installFailed: "falló la instalación: {error}",
    cancelledBeforeSave: "Instalación del catálogo cancelada antes de guardar durante el cierre del daemon",
    saveUnconfirmed:
      "No se pudo confirmar el guardado de la plantilla: {error}. Se conservaron los recursos verificados porque la publicación podría haberse completado. Vuelve a cargar las plantillas antes de reintentar.",
    reloadNotConfirmed:
      "La plantilla se guardó, pero el daemon se detuvo antes de recargarla. Vuelve a conectarte y revisa las plantillas antes de reintentar.",
  },
  backups: {
    alreadyRunning: "Ya hay una operación de copia de seguridad en curso. Reintenta en breve.",
    reloadNotConfirmed:
      "La copia de seguridad se restauró en disco, pero el daemon se detuvo antes de recargarla. Vuelve a conectarte y revisa la configuración",
    workerStartFailed: "No se pudo iniciar el proceso de copia de seguridad: {error}",
    unconfirmed:
      "La operación de copia de seguridad no terminó en tres segundos y aún podría completarse. Comprueba el almacenamiento de estado y vuelve a conectarte para revisar la configuración antes de reintentar",
  },
  installation: {
    setupInProgress: "La configuración del entorno de ejecución sigue en curso. Vuelve a comprobar en breve",
    checkRunning: "Ya hay una comprobación de instalación en ejecución. Vuelve a comprobar en breve",
  },
  recovery: {
    noStartupBlock: "Este LCD no tiene un bloqueo de recuperación de inicio. Actualiza su estado",
    clearNotAccepted: "El daemon se detuvo antes de aceptar el desbloqueo de recuperación",
    noFailedMedia: "No hay contenido con errores para reintentar. Actualiza su estado",
    mediaRetryQueued: "Ya hay un reintento de contenido en cola",
    mediaRetryNotAccepted: "El daemon se detuvo antes de aceptar el reintento de contenido",
    openRgbNotFailed: "OpenRGB no está activado con un error. Actualiza su estado",
    openRgbRetryQueued: "Ya hay un reintento de OpenRGB en cola",
    openRgbRetryNotAccepted: "El daemon se detuvo antes de aceptar el reintento de OpenRGB",
  },
  lcd: {
    startupUploadBusy: "Espera a que termine la carga de la imagen de inicio antes de cambiar el estado del LCD",
    brightnessOutOfRange: "El brillo del LCD debe estar entre 0 y 100",
    brightnessRequestIdTooLong: "El ID de la solicitud de brillo del LCD es demasiado largo",
    brightnessUnconfirmed: "No se confirmó la aplicación del brillo del LCD: {error}",
  },
  startupImage: {
    unsupported: "El dispositivo conectado no admite cargar una imagen de inicio",
    tooLarge: "La imagen de inicio supera el límite de datos del dispositivo",
    invalidJpeg: "JPEG de inicio no válido o demasiado grande",
    alreadyRunning: "Aún hay otra carga de imagen de inicio en curso",
    notQueued: "El daemon se detuvo; la imagen de inicio no se puso en cola",
    jobNotCurrent: "La tarea de imagen de inicio ya no es la actual",
  },
  screenMotor: {
    ownerUnknown: "No se puede verificar qué servicio controlaba el dispositivo. Reinicia el daemon antes de mover la pantalla.",
    unknownOutcome: "El motor no respondió o la respuesta no es válida. Espera a que la pantalla se detenga, despeja su recorrido y vuelve a calibrarla.",
    unknown: "Se desconoce la posición de la pantalla. Calibra primero.",
    changed: "La posición de la pantalla cambió. Vuelve a comprobar la posición inicial.",
    busy: "La pantalla ya se está moviendo.",
    stopping: "El daemon se está deteniendo.",
    disconnected: "El controlador de la pantalla se desconectó, cambió o ya no es el único conectado.",
    suspended: "El sistema se suspendió durante la operación. Comprueba la posición de la pantalla antes de continuar.",
    lostPosition: "El sistema se suspendió mientras la pantalla se movía. Se desconoce su posición.",
    controller: "Conecta un solo controlador LED HydroShift II OLED Curve.",
    missing: "La pantalla seleccionada ya no está conectada.",
    inactive: "Esta secuencia de la pantalla ya no está activa.",
    invalid: "Usa de 1 a 16 pasos con ángulos de 0 a 45°, alturas del 0 al 100% y pausas de 0 a 30000 ms.",
    startFailed: "No se pudo iniciar la operación de la pantalla. {error}",
    stayedBusy: "El motor {motor} de la pantalla siguió ocupado durante {seconds} s.",
    clearFailed: "No se pudo borrar la posición de la pantalla. {error}",
    saveFailed: "No se pudo guardar la posición de la pantalla. {error}",
    failed: "Error del motor de la pantalla: {error}",
  },
  desktop: {
    notFailed: "La pantalla de escritorio seleccionada ya no está en estado de error. Actualiza su estado.",
    retryNotQueued: "El daemon se está deteniendo. El reintento no se puso en cola",
  },
  displayMode: {
    pidUnavailable: "PID de producto del dispositivo no disponible",
    notQueued: "El daemon se está deteniendo. El cambio de modo no se puso en cola",
    unsupported: "el dispositivo no admite cambiar el modo de pantalla",
  },
  preview: {
    templateCatalogBusy: "La revisión del catálogo está ocupada. Reintenta la vista previa de esta plantilla en breve",
    renderFailed: "falló la generación de la vista previa: {error}",
    assetFailed: "falló la creación del recurso de vista previa: {error}",
    sensorEntryRequired: "La vista previa de sensor requiere una entrada LCD de medidor de sensor",
    sensorSizeInvalid: "El tamaño de la vista previa de sensor debe estar entre 1 y {max} píxeles",
    sensorSettingsRequired: "La vista previa de sensor requiere ajustes del sensor",
    sensorCatalogBusy: "La revisión del catálogo está ocupada. Reintenta la vista previa de este sensor en breve",
    sensorNoFrame: "La vista previa de sensor no generó ningún fotograma",
    sensorFailed: "Falló la vista previa de sensor: {error}",
  },
  pixelClean: {
    requestExpired: "La solicitud de limpieza de píxeles caducó",
    startTimeout: "se agotó el tiempo de espera al iniciar la limpieza de píxeles: {error}",
    stopTimeout: "se agotó el tiempo de espera al detener la limpieza de píxeles: {error}",
    sessionIdRequired: "se requiere session_id",
    preparationExpired: "Preparación de limpieza de píxeles desconocida o caducada",
    groupRecoveryRunning: "La recuperación del grupo LCD sigue en curso",
    startupUploadRunning: "La carga de la imagen de inicio sigue en curso",
    mediaPreparationBusy:
      "Espera a que termine la preparación del contenido LCD antes de iniciar la limpieza de píxeles",
    preparationPending: "Hay otra preparación de limpieza de píxeles pendiente",
    targetsBusy: "Las pantallas LCD de destino están ocupadas. Reintenta en breve.",
    lcdNotInitialized:
      "La inicialización del LCD no ha terminado. Revisa el Estado de la instalación antes de iniciar la limpieza de píxeles.",
    tooManyConcurrent: "Se pueden limpiar como máximo 16 LCD a la vez",
    noMatchingTargets: "Ningún LCD activo coincide con la solicitud",
    tooManyTargets: "La limpieza de píxeles admite como máximo 16 destinos por solicitud",
    sessionIdFailed: "Al crear el ID de sesión de limpieza de píxeles: {error}",
    preparationStartFailed: "Al iniciar la preparación de limpieza de píxeles: {error}",
    unknownPreparation: "Preparación de limpieza de píxeles desconocida",
    notReady: "La limpieza de píxeles no está lista",
    lcdDisconnected: "El LCD se desconectó durante la preparación. Se conservó la sesión anterior.",
    lcdChanged: "El LCD cambió durante la preparación. Se conservó la sesión anterior.",
  },
  wireless: {
    queueFull: "la cola de operaciones inalámbricas está llena",
    idsExhausted: "se agotaron los ID de operaciones inalámbricas",
    operationNotFound: "operación inalámbrica no encontrada o caducada",
    invalidMac: "dirección MAC inalámbrica no válida",
    invalidDeviceId: "formato de device_id no válido",
    queueDisconnected: "la cola de comandos inalámbricos está desconectada",
    noDevice: "no se encontró ningún dispositivo inalámbrico",
    bindingLocked: "La vinculación inalámbrica está bloqueada. Desbloquéala para vincular o desvincular dispositivos.",
  },
  tuning: {
    alreadyRunning: "Ya hay una calibración de refrigeración en curso",
    fallbackActive:
      "Los ventiladores están a velocidad máxima porque falta una temperatura. Corrígelo antes de calibrar",
    noGroups: "No hay conectado ningún grupo de ventiladores que se pueda calibrar",
    noTemperature:
      "No se puede leer ninguna temperatura. Ejecuta el daemon como servicio o como administrador para que pueda leer la temperatura de la CPU",
    cpuTemperatureMissing:
      "No se puede leer la temperatura de la CPU, y la calibración carga la CPU con los ventiladores a baja velocidad. Ejecuta el daemon como servicio o como administrador",
    roomTemperature: "La temperatura ambiente debe estar entre -20 y 60 °C",
    notSaved: "El daemon no pudo guardar esto. Revisa su registro para ver el motivo",
    cardNotFree:
      "Ahora no se pueden controlar los ventiladores de la tarjeta gráfica. Cierra otros programas que los ajusten o deja esa opción desactivada",
    groupAway:
      "Un grupo de ventiladores de tu calibración completa no está conectado. Vuelve a conectarlo o ejecuta la parte Ventiladores y CPU con los ventiladores que tienes ahora",
    noMeasurements: "Ejecuta primero la parte Ventiladores y CPU de la calibración",
    import: {
      tooLarge: "Esta respuesta supera los 256 KB, así que no se leyó",
      notJson: "No se encontró una respuesta en el formato esperado: {detail}",
      wrongFormat: "Esta respuesta es para otra versión del formato: {found}",
      noModes: "Esta respuesta no contiene ningún modo",
      nothingUsable: "Ningún modo de esta respuesta pasó la comprobación",
      unknownMode: "La aplicación no conoce el modo \"{name}\", así que se omitió",
      unreadableMode: "No se pudo leer este modo: {detail}",
      fullForced: "El modo Máximo siempre hace girar todos los ventiladores al 100 %",
      unknownGroup: "No hay ningún grupo de ventiladores llamado \"{group}\", así que se omitió",
      missingGroup: "No dice nada sobre {group}",
      legCount: "{group} necesita entre una y cuatro curvas",
      legDropped: "{group} puede seguir un solo sensor, así que se omitió su curva para la {sensor}",
      unknownSensor: "{group} sigue \"{name}\", que la calibración no midió",
      sensorNotRead: "{group} sigue la {sensor}, que la calibración no leyó",
      pointCount: "{group} necesita entre 2 y 16 puntos",
      pointRange: "{group} tiene un punto fuera de 0 a 110 °C o de 0 a 100 %",
      fallingCurve: "{group} reduce la velocidad al calentarse, a {celsius} °C",
      raisedToMinimum: "{group} se subió al {percent} %, lo más lento a lo que sus ventiladores giran con fiabilidad",
      raisedToChosen: "{group} se subió al {percent} %, la velocidad más lenta que elegiste",
      raisedToUnheard: "{group} se subió al {percent} %; por debajo de eso no hace menos ruido",
      extendedToFull: "Se hizo que {group} llegue al 100 % a los {celsius} °C",
      raisedToProtection: "{group} se subió donde giraba despacio estando caliente",
      raisedToMeasured: "{group} se subió donde era más lento que todo lo que probó la calibración",
      raisedToBoard: "{group} se subió al {percent} % para contener la temperatura de la placa o de una unidad",
      unknownResponse: "{group} pidió una respuesta que la aplicación no conoce, así que se usa la habitual del modo",
      responseBounded: "{group} pidió una respuesta fuera del rango seguro, así que se ajustó a él",
      onlyParts: "{group} solo sigue una placa o una unidad. También debe seguir la CPU, la tarjeta gráfica o el líquido",
      partNotRead: "{part} no se puede leer ahora, así que ningún ventilador lo sigue",
      cpuNotFollowed: "La CPU depende de {group}, que no sigue su temperatura",
      pumpLeft: "No dice nada de la bomba, así que se usa la configuración propia de la aplicación",
      pumpNotTested: "La bomba no se ha calibrado, así que se omitió su curva",
    },
    noMicrophone: "La parte Sonido y su prueba necesitan un micrófono",
    noPump: "La parte Bomba necesita una bomba que esta aplicación controle y que informe su velocidad",
    gameNeedsFansPart: "Ejecuta primero la parte Ventiladores y CPU, con los mismos ventiladores conectados",
    modeSensorMissing: "Ahora no se puede leer una temperatura que sigue un modo, así que no se pueden probar los modos",
    graphicsUnreadable: "No se pueden leer la temperatura ni la carga de la tarjeta gráfica, así que la parte Juego no puede ejecutarse",
    runActive: "Espera a que termine la calibración antes de aplicar un modo",
    deleteWhileRunning: "Espera a que termine la calibración antes de cambiar los resultados",
    noProfile: "Primero ejecuta una calibración",
    unknownRun: "Esa calibración no está en curso",
    abort: {
      boardLimit: "Calibración detenida: una temperatura de la placa base o de una unidad alcanzó su límite de seguridad",
      microphoneLost: "Calibración detenida: el micrófono dejó de responder",
      cardStuck: "Calibración detenida: la tarjeta gráfica no recuperó el control de sus ventiladores",
      notHeard: "Calibración detenida: el micrófono no oye diferencia entre ventiladores lentos y rápidos",
      cancelled: "Se canceló la calibración",
      hardLimit: "La calibración se detuvo: la {sensor} alcanzó su límite de seguridad",
      sensorLost: "La calibración se detuvo: la {sensor} dejó de informarse",
      appSilent: "La calibración se detuvo: la aplicación dejó de responder",
      deviceLost: "La calibración se detuvo: desapareció un grupo de ventiladores",
      resumed: "La calibración se detuvo: el equipo entró en suspensión",
      timeout: "La calibración se detuvo: duró demasiado",
      stalled: "La calibración se detuvo: la tarea de calibración del daemon dejó de responder",
    },
    finding: {
      partsMostly:
        "{group} enfría otras partes más que la CPU: {parts}. Hasta {celsius} °C más con estos ventiladores lentos. Todos los modos hacen que respondan también a esas partes",
      partsToo: "{group} también enfría: {parts}. Hasta {celsius} °C más con estos ventiladores lentos. Todos los modos hacen que respondan también a esas partes",
      rampFixed:
        "{group} suena por un momento {db} dB más fuerte que a su velocidad final cuando acelera de golpe. Acelerar más despacio lo evita, así que Silencioso y Equilibrado lo hacen",
      rampAlways: "{group} suena por un momento {db} dB más fuerte que a su velocidad final cuando acelera, incluso despacio",
      soundLoudestGroup: "{group} es la parte más ruidosa a la velocidad máxima: hace que el PC suene {db} dB más fuerte que al mínimo",
      soundLoudestPump: "La bomba es la parte más ruidosa a la velocidad máxima: hace que el PC suene {db} dB más fuerte que al mínimo",
      soundFanLouder:
        "El ventilador {fan} de {group} suena {db} dB más fuerte que los demás de su grupo. Puede ser el más cercano al micrófono, o estar desgastado",
      soundFanUnheard:
        "El ventilador {fan} de {group} nunca informó de su velocidad máxima mientras giraba solo, así que no se dice nada sobre cómo suena. Ejecuta de nuevo la parte Sonido para oírlo",
      soundFanTone:
        "El ventilador {fan} de {group} hace un tono que los demás no hacen, cerca de {hz} Hz a la velocidad máxima. Puede ser un rodamiento desgastado o algo que lo roza",
      soundAmplified:
        "{first} y {second} se amplifican entre sí entre el {low}% y el {high}%: juntos suenan {db} dB más fuerte que la suma de sus ruidos",
      soundAmplifiedKept:
        "{first} y {second} se amplifican entre sí entre el {low}% y el {high}%: juntos suenan {db} dB más fuerte que la suma de sus ruidos. Silencioso y Equilibrado los mantienen ahí a velocidades distintas",
      soundCardSkipped:
        "La tarjeta gráfica estaba caliente u ocupada, así que no se escucharon sus ventiladores. Ejecuta de nuevo la parte Sonido cuando esté fría y sin carga",
      soundAmplifiedPump:
        "Los ventiladores y la bomba se amplifican entre sí cuando los ventiladores van entre el {low}% y el {high}%: juntos suenan {db} dB más fuerte que la suma de sus ruidos",
      soundCard:
        "Los ventiladores de la tarjeta gráfica hacen que el PC suene {db} dB más fuerte al {percent}% y {full} dB a velocidad máxima",
      soundPumpUnheard: "La bomba no se oye hasta el {percent}% de su intervalo, así que ningún modo la baja de ahí",
      soundUnsure:
        "La habitación tenía demasiado ruido o cambió durante {count} de {total} mediciones de sonido. Repite la parte Sonido cuando haya más silencio",
      slowFan: "El ventilador {fan} de {group} gira mucho más lento que los demás o no gira",
      fansStopLow:
        "Los ventiladores de {group} se detienen al {percent} % o menos, así que todos los modos los mantienen al {min} % o más",
      ineffectiveGroup:
        "{group} no cambió ninguna temperatura en más de 1 °C, así que todos los modos lo mantienen lento",
      humBand: "{group} zumba entre {low} y {high} rpm; los modos saltan ese intervalo",
      inaudibleBelow:
        "{group} suena menos que la habitación hasta el {percent} %; hacerlo girar más lento no aporta nada",
      inaudibleChosen:
        "{group} suena menos que la habitación hasta el {percent} %. Los modos lo mantienen al {slowest} % o más, como elegiste",
      inaudibleKept:
        "{group} suena menos que la habitación hasta el {percent} %, así que los modos lo mantienen al {slowest} % o más",
      littleGainAbove: "Hacer girar {group} a más del {percent} % baja las temperaturas menos de medio grado",
      limitReached:
        "La {sensor} alcanzó {celsius} °C durante la calibración, así que ningún modo hace girar los ventiladores tan lento a plena carga",
      limitAtFullSpeed:
        "La {sensor} alcanzó {celsius} °C con todos los ventiladores a velocidad máxima, así que esa parte de la calibración terminó antes",
      cpuLimited:
        "La CPU se mantiene sola a {celsius} °C a plena carga cediendo potencia, hagan lo que hagan los ventiladores. Con ventiladores más lentos pierde velocidad en lugar de calentarse: cerca del {percent} % de su potencia con los ventiladores al mínimo",
      loopUnreadable:
        "La CPU se quedó a la misma temperatura con cualquier velocidad de ventilador y este equipo no informa de nada más con lo que juzgar su refrigeración, así que los resultados de la CPU dicen poco",
      partLoadLimited:
        "Incluso con carga parcial, la CPU alcanzó {celsius} °C, donde se limita sola, así que no se pudo medir bien lo que hace cada grupo de ventiladores. Repite la calibración cuando la habitación esté más fría",
      loadUnsteady:
        "La misma carga de CPU consumió {low} W en un momento y {high} W en otro. Probablemente otro programa estuvo ocupado mientras tanto, así que estas cifras son menos fiables. Cierra los programas que trabajan en segundo plano y vuelve a ejecutar esta calibración",
      loadHigher:
        "La carga media de CPU consumió {high} W aquí y {low} W en otra calibración. Probablemente otro programa estuvo ocupado durante esta, así que sus cifras son menos fiables. Cierra los programas que trabajan en segundo plano y vuelve a ejecutar esta calibración",
      roomWarmed:
        "El equipo estuvo {celsius} °C más caliente al final de la calibración de la CPU que al principio con las mismas velocidades de ventilador, como ocurre cuando una habitación se calienta durante una calibración larga. Los resultados lo tienen en cuenta",
      roomCooled:
        "El equipo estuvo {celsius} °C más frío al final de la calibración de la CPU que al principio con las mismas velocidades de ventilador, porque la habitación se enfrió. Los resultados lo tienen en cuenta",
      roomUnsteady:
        "Las mismas velocidades de ventilador dieron lecturas con {celsius} °C de diferencia al principio y al final de la calibración de la CPU, demasiado para tenerlo en cuenta. Los resultados de la CPU son menos fiables; repite la calibración cuando la temperatura de la habitación sea estable",
      partLoadHotter:
        "Con {threads} hilos ocupados, la CPU estuvo un {percent} % más caliente por cada vatio que a plena carga. Las predicciones para cargas más ligeras usan esa cifra",
      partLoadCooler:
        "Con {threads} hilos ocupados, la CPU estuvo un {percent} % más fría por cada vatio que a plena carga. Las predicciones para cargas más ligeras usan esa cifra",
      boardLimit:
        "{sensor} alcanzó {celsius} °C con carga y los ventiladores al {speeds} %, así que ningún modo los hace girar tan lento a plena carga",
      boardLimitFullSpeed:
        "{sensor} alcanzó {celsius} °C con carga y todos los ventiladores a velocidad máxima. Los ventiladores no pueden bajarla; revisa el flujo de aire a su alrededor",
      pumpTunedDegrees:
        "Bajar la bomba al mínimo cuesta cerca de {celsius} °C a plena carga. Cada modo hace girar la bomba tan lento como se lo permite",
      pumpTunedPower:
        "Bajar la bomba al mínimo le cuesta a la CPU cerca del {percent} % de su potencia a plena carga. Cada modo hace girar la bomba tan lento como se lo permite",
      pumpFree:
        "Bajar la bomba al mínimo no cuesta nada medible, así que todos los modos salvo Máximo la hacen girar lento",
      pumpLimit:
        "Con la bomba al {percent} % de su rango se alcanzó un límite de temperatura a plena carga, así que ningún modo la hace girar tan lento con carga",
      pumpSkippedNotFollowing:
        "La bomba no llegó a velocidad máxima cuando se le pidió, así que se dejó como estaba y no se ajustó",
      pumpSkippedNoCpuStep: "El paso de CPU no dio un resultado utilizable, así que la bomba no se ajustó",
      cpuLoadHalved:
        "La CPU alcanzó {celsius} °C con todos los ventiladores a velocidad máxima, así que la calibración de CPU usó la mitad de los núcleos",
      cpuPhaseSkipped:
        "La CPU alcanzó {celsius} °C a velocidad máxima incluso con la mitad de los núcleos, así que se omitió la calibración de CPU",
      groupUntuned:
        "{group} no tuvo efecto sobre la CPU y se dejó como estaba. Ejecuta el paso de gráficos para ajustarlo",
      coolsWorse:
        "La CPU se calienta ahora un {percent}% más con la misma potencia que en la calibración completa. Busca polvo y ventiladores que giren despacio y, si eso no ayuda, vuelve a ejecutar la parte Ventiladores y CPU",
      coolsTheSame:
        "La calibración rápida no encontró un cambio claro en la refrigeración desde la calibración completa",
      quickOnly:
        "Estos modos vienen de una calibración rápida. Trata igual a todos los grupos de ventiladores y solo estima dónde se estabilizan las temperaturas. La calibración completa, empezando por Ventiladores y CPU, averigua qué hace cada grupo",
      hotSinceFullTest:
        "La calibración rápida llegó a un límite de temperatura que la calibración completa no alcanzó con las mismas velocidades. Busca polvo, ventiladores parados y una bomba que no funcione, y luego vuelve a ejecutar la parte Ventiladores y CPU",
      fanDead: "El ventilador {fan} de {group} no giró ni a velocidad máxima en la calibración rápida. Revísalo, y también su cable",
      gpuLoadUnsteady:
        "La carga gráfica fue inestable, así que los resultados de la tarjeta gráfica son menos fiables",
      aioHeaderFans:
        "Los ventiladores conectados a la refrigeración líquida no se ajustan y pueden haber alterado los resultados",
      lowConfidence:
        "Los grupos de ventiladores no actúan de forma independiente (el punto de control se desvió {celsius} °C), así que los resultados son menos fiables. Una calibración completa mide más puntos",
      microphoneNoDifference:
        "No se usó el micrófono: la velocidad máxima no sonó claramente más fuerte que una velocidad baja. Puede que tenga nivelación automática, que esté demasiado lejos o que la habitación sea demasiado ruidosa",
      microphoneTooNoisy: "No se usó el micrófono: la habitación era demasiado ruidosa o variable para medir",
      microphoneUnavailable: "No se usó el micrófono: no llegaron lecturas",
    },
  },
};

export default messages;
