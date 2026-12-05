#!/bin/bash

# Script para seleccionar la interfaz de CreationDE
# Usage: ./select_interface.sh [modern|advanced|default]

INTERFACE=$1

if [ -z "$INTERFACE" ]; then
    echo "Seleccione una interfaz:"
    echo "1) modern - Interfaz moderna con efectos Liquid Glass"
    echo "2) advanced - Interfaz avanzada con efectos"
    echo "3) default - Interfaz por defecto"
    exit 1
fi

case $INTERFACE in
    "modern")
        echo "Seleccionando interfaz moderna..."
        cp /home/angelito/Dev/OpenCosmicProject/ui/creationde/qml/modern.qml /home/angelito/Dev/OpenCosmicProject/ui/creationde/qml/main.qml
        echo "Interfaz moderna activada"
        ;;
    "advanced")
        echo "Seleccionando interfaz avanzada..."
        cp /home/angelito/Dev/OpenCosmicProject/ui/creationde/qml/advanced.qml /home/angelito/Dev/OpenCosmicProject/ui/creationde/qml/main.qml
        echo "Interfaz avanzada activada"
        ;;
    "default")
        echo "Seleccionando interfaz por defecto..."
        cp /home/angelito/Dev/OpenCosmicProject/ui/creationde/qml/main.qml.backup /home/angelito/Dev/OpenCosmicProject/ui/creationde/qml/main.qml
        echo "Interfaz por defecto activada"
        ;;
    *)
        echo "Interfaz no reconocida. Use: modern, advanced o default"
        exit 1
        ;;
esac