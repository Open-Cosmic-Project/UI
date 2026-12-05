# CreationDE - Shell móvil de CosmicOS

## Descripción

Shell móvil de CosmicOS desarrollado en Qt6 y QML optimizado para pantallas táctiles y navegación por gestos. 
Inspirado en los estilos modernos de MagicOS 11 y HarmonyOS 7 con efectos tipo Liquid Glass dinámicos.

## Características

- Interfaz moderna con efectos tipo Liquid Glass
- Adaptación automática de colores según el fondo de pantalla (wallpaper)
- Soporte completo para pantallas táctiles
- Navegación por gestos optimizada
- Efectos visuales dinámicos y fluidos

## Componentes

- Lanzador de aplicaciones con efectos tipo Liquid Glass
- Barra de estado moderna con indicadores de conexión
- Panel de notificaciones con efecto vidrio
- Diseño responsivo para diferentes resoluciones

## Compilación

El proyecto se compila para ARM64 como se demostró anteriormente.

## Mejoras Implementadas

- Mayor uso de C++ en el backend (main.cpp)
- Efectos tipo Liquid Glass dinámicos según el fondo de pantalla
- Adaptación automática de colores al wallpaper
- Interfaz completamente optimizada para pantallas táctiles

## Alcance Acordado

- Shell oficial: lanzador de apps, barra de estado, pantalla de bloqueo y panel de control.
- Desarrollado en Qt6 y QML optimizado para pantallas táctiles y navegación por gestos.

## Configuración

Para seleccionar entre diferentes interfaces:
```bash
./select_interface.sh modern    # Interfaz moderna con efectos Liquid Glass
./select_interface.sh advanced  # Interfaz avanzada
./select_interface.sh default   # Interfaz por defecto
```

## Requisitos

- Qt6 6.5 o superior
- Compilador C++17 compatible
- Soporte para Qt Quick y Qt Wayland

## Autor

CosmicOS Team