<h1 align="center">
    Hackxpansion
</h1>

<h3 align="center">
    <a href="https://hackxpansion.koeg.dev">Website</a>
    <br/>
</h3>

<h4 align="center">
    A handheld console with 4 expansion solts
</h4>

<div align="center">
    <img src="images/Hero.png" width="600">
</div>

## Key Features

- Resistor based module identification at start up
- [2" 240x320 ST7789 LCD panel](https://www.buydisplay.com/2-inch-ips-tft-lcd-display-ips-panel-screen-240x320-for-smart-watch)
- RP2354 MCU
- Easily adaptable [module standard](https://hackxpansion.dino.icu/docs/detailed/card)
- Rust firmware with [embassy](https://embassy.dev/) and [slint-ui](https://slint.dev/)

## Why?

I really like the idea of modules, and modular things, and making people work together, so I made this.

## PCB

The console has two 4 layer PCBs designed in KiCAD, a main-board and a daughter-board, designed for JLC's basic process. 

![irl pcb without some connectors and swithc](images/IRL-main.jpg)

### Main-Board

![main-board schematic](images/Main-Board-schematic.png)
![main-board pcb](images/Main-Board-pcb.png)
![main-board render](blender/images/MainBoardFront.webp)

### Daughter-Board

![daughter-board schematic](images/Daughter-Board-schematic.png)
![daughter-board pcb](images/Daughter-Board-pcb.png)
![daughter-board render](blender/images/DaughterBoardFront.webp)

## Making Your Own Modules

There are three simple steps to making your own module:

1. Design the module PCB in KiCAD
2. Design the module case in CAD
3. Write a driver for the module

There are detailed docs on the [hackxpansion website](https://hackxpansion.dino.icu/docs)

## Case

The case is designed in Autodesk Fusion, there are .f3z files in the hardware directory.

The models have parameters that can be adjusted to fit your needs.

## Shoutouts

Thank you so much for [Simon](https://github.com/NEOgHacking) who helped with the fanout of the RP, and also gave a ton of constructive feedback!!!!

## Zine

<img src="Zine.png" alt="magazine page" width="800">

## BOM for Console

Can be found in a [CSV file](hardware/hackxpansion/BOM.csv). Each component has an LCSC part number attached that can be used to find the component on the LCSC website.

## AI Deceleration

In creation of the website AI was heavily used, the architecture was designed by me, but I didn't read every line of code.

In creation of the firmware AI was used lightly and was strongly guided, every line of code was reviewed and questioned, the majority of the core firmware was written by hand, AI later pointed out issues.
