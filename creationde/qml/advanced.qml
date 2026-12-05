// Configuración avanzada para CreationDE con efectos tipo Liquid Glass

import QtQuick 2.15
import QtQuick.Controls 2.15
import QtQuick.Layouts 1.15

ApplicationWindow {
    id: window
    visible: true
    width: 800
    height: 600
    title: "CreationDE - CosmicOS"
    
    // Efecto Liquid Glass principal
    Rectangle {
        anchors.fill: parent
        color: "#80000000" // Semi-transparente
        
        // Capa de vidrio con efectos
        Rectangle {
            anchors.fill: parent
            color: "transparent"
            border.color: "#80FFFFFF"
            border.width: 1
            radius: 20
            
            // Efecto de brillo suave para tipo Liquid Glass
            gradient: Gradient {
                GradientStop { position: 0.0; color: "transparent" }
                GradientStop { position: 0.3; color: "#40FFFFFF" }
                GradientStop { position: 0.7; color: "#20FFFFFF" }
                GradientStop { position: 1.0; color: "transparent" }
            }
            
            // Efecto de sombra suave
            layer.enabled: true
            layer.effect: DropShadow {
                horizontalOffset: 0
                verticalOffset: 0
                radius: 20
                samples: 20
                color: "#40000000"
            }
        }
    }
    
    // Barra de estado con efecto Liquid Glass
    Rectangle {
        anchors.top: parent.top
        width: parent.width
        height: 50
        color: "#80000000"
        radius: 10
        
        RowLayout {
            anchors.fill: parent
            spacing: 10
            
            Text {
                text: "CosmicOS"
                font.pixelSize: 16
                font.bold: true
                color: "white"
                verticalAlignment: Text.AlignVCenter
                Layout.leftMargin: 10
            }
            
            Item { Layout.fillWidth: true }
            
            Row {
                spacing: 5
                
                // Indicadores de estado con efecto vidrio
                Rectangle {
                    width: 20
                    height: 20
                    color: "#80FFFFFF"
                    border.color: "white"
                    border.width: 1
                    radius: 10
                    
                    gradient: Gradient {
                        GradientStop { position: 0.0; color: "transparent" }
                        GradientStop { position: 0.5; color: "#80FFFFFF" }
                        GradientStop { position: 1.0; color: "transparent" }
                    }
                }
                
                Text {
                    text: "WiFi"
                    color: "white"
                    font.pixelSize: 12
                }
            }
        }
    }
    
    // Panel de aplicaciones con efectos tipo Liquid Glass
    GridView {
        anchors.top: parent.top
        anchors.topMargin: 50
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 50
        anchors.left: parent.left
        anchors.right: parent.right
        
        cellWidth: 100
        cellHeight: 120
        
        model: ListModel {
            ListElement { name: "App 1"; icon: "app1.png" }
            ListElement { name: "App 2"; icon: "app2.png" }
            ListElement { name: "App 3"; icon: "app3.png" }
            ListElement { name: "App 4"; icon: "app4.png" }
        }
        
        delegate: Item {
            width: GridView.view.cellWidth
            height: GridView.view.cellHeight
            
            Column {
                anchors.centerIn: parent
                
                // Icono con efecto Liquid Glass
                Rectangle {
                    width: 60
                    height: 60
                    radius: 15
                    color: "#80FFFFFF"
                    border.color: "white"
                    border.width: 1
                    
                    // Efecto de brillo para tipo Liquid Glass
                    gradient: Gradient {
                        GradientStop { position: 0.0; color: "transparent" }
                        GradientStop { position: 0.5; color: "#80FFFFFF" }
                        GradientStop { position: 1.0; color: "transparent" }
                    }
                    
                    // Efecto de sombra
                    layer.enabled: true
                    layer.effect: DropShadow {
                        horizontalOffset: 2
                        verticalOffset: 2
                        radius: 5
                        samples: 10
                        color: "#40000000"
                    }
                }
                
                Text {
                    text: name
                    color: "white"
                    font.pixelSize: 12
                    horizontalAlignment: Text.AlignHCenter
                    width: parent.width
                }
            }
        }
    }
}