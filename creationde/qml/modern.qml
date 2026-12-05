// Interfaz moderna para CreationDE inspirada en MagicOS 11 y HarmonyOS 7
import QtQuick 2.15
import QtQuick.Controls 2.15
import QtQuick.Layouts 1.15
import QtGraphicalEffects 1.15

ApplicationWindow {
    id: window
    visible: true
    width: 800
    height: 600
    title: "CreationDE - CosmicOS"
    
    // Fondo con efecto degradado moderno
    Rectangle {
        anchors.fill: parent
        gradient: Gradient {
            GradientStop { position: 0.0; color: "#1a1a2e" }
            GradientStop { position: 0.5; color: "#16213e" }
            GradientStop { position: 1.0; color: "#0f3460" }
        }
        
        // Efecto de vidrio liquido principal
        Rectangle {
            anchors.fill: parent
            color: "transparent"
            border.color: "#80FFFFFF"
            border.width: 1
            radius: 20
            
            // Gradiente suave para efecto de vidrio
            gradient: Gradient {
                GradientStop { position: 0.0; color: "transparent" }
                GradientStop { position: 0.3; color: "#40FFFFFF" }
                GradientStop { position: 0.7; color: "#20FFFFFF" }
                GradientStop { position: 1.0; color: "transparent" }
            }
            
            // Efecto de brillo suave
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
    
    // Barra de estado moderna
    Rectangle {
        anchors.top: parent.top
        width: parent.width
        height: 50
        color: "transparent"
        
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
                spacing: 8
                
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
            
            // Icono de batería
            Rectangle {
                width: 30
                height: 20
                color: "#80FFFFFF"
                border.color: "white"
                border.width: 1
                radius: 5
                
                gradient: Gradient {
                    GradientStop { position: 0.0; color: "transparent" }
                    GradientStop { position: 0.5; color: "#80FFFFFF" }
                    GradientStop { position: 1.0; color: "transparent" }
                }
                
                Text {
                    text: "75%"
                    color: "white"
                    font.pixelSize: 10
                    anchors.centerIn: parent
                }
            }
        }
    }
    
    // Panel de aplicaciones moderno con efectos tipo Liquid Glass
    GridView {
        anchors.top: parent.top
        anchors.topMargin: 50
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 50
        anchors.left: parent.left
        anchors.right: parent.right
        
        cellWidth: 120
        cellHeight: 140
        
        model: ListModel {
            ListElement { name: "App 1"; icon: "app1.png" }
            ListElement { name: "App 2"; icon: "app2.png" }
            ListElement { name: "App 3"; icon: "app3.png" }
            ListElement { name: "App 4"; icon: "app4.png" }
            ListElement { name: "App 5"; icon: "app5.png" }
            ListElement { name: "App 6"; icon: "app6.png" }
        }
        
        delegate: Item {
            width: GridView.view.cellWidth
            height: GridView.view.cellHeight
            
            Column {
                anchors.centerIn: parent
                
                // Icono con efecto Liquid Glass moderno
                Rectangle {
                    width: 70
                    height: 70
                    radius: 20
                    color: "#80FFFFFF"
                    border.color: "white"
                    border.width: 1
                    
                    gradient: Gradient {
                        GradientStop { position: 0.0; color: "transparent" }
                        GradientStop { position: 0.5; color: "#80FFFFFF" }
                        GradientStop { position: 1.0; color: "transparent" }
                    }
                    
                    // Efecto de sombra suave
                    layer.enabled: true
                    layer.effect: DropShadow {
                        horizontalOffset: 2
                        verticalOffset: 2
                        radius: 5
                        samples: 10
                        color: "#40000000"
                    }
                    
                    // Icono central (simulado)
                    Rectangle {
                        anchors.centerIn: parent
                        width: 30
                        height: 30
                        color: "#40FFFFFF"
                        radius: 15
                        
                        gradient: Gradient {
                            GradientStop { position: 0.0; color: "transparent" }
                            GradientStop { position: 0.5; color: "#80FFFFFF" }
                            GradientStop { position: 1.0; color: "transparent" }
                        }
                    }
                }
                
                Text {
                    text: name
                    color: "white"
                    font.pixelSize: 12
                    horizontalAlignment: Text.AlignHCenter
                    width: parent.width
                    font.bold: true
                }
            }
        }
    }
    
    // Panel de notificaciones
    Rectangle {
        anchors.bottom: parent.bottom
        width: parent.width
        height: 80
        color: "#80000000"
        radius: 15
        
        RowLayout {
            anchors.fill: parent
            spacing: 10
            
            // Notificación de prueba
            Rectangle {
                width: 200
                height: 60
                color: "transparent"
                border.color: "#80FFFFFF"
                border.width: 1
                radius: 10
                
                gradient: Gradient {
                    GradientStop { position: 0.0; color: "transparent" }
                    GradientStop { position: 0.5; color: "#40FFFFFF" }
                    GradientStop { position: 1.0; color: "transparent" }
                }
                
                Text {
                    text: "Notificación de prueba"
                    color: "white"
                    font.pixelSize: 12
                    anchors.centerIn: parent
                }
            }
            
            Item { Layout.fillWidth: true }
        }
    }
}