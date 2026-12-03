# Supported devices

stripsmith prints on Brother P-touch label printers that use the raster command set. Only the PT-P750W has been tested on hardware. The other models follow Brother's documented command reference and are untested.

stripsmith reaches a printer over the network only (raw TCP port 9100, with status read over IPP and SNMP). Bluetooth-only and USB-only use is not possible yet.

| Model | Family | Network | Resolution | Max tape width | Testing | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| PT-P750W | PT-P750W | Wi-Fi | 180 dpi | 24 mm | Tested on hardware | |
| PT-E550W | PT-P750W | Wi-Fi | 180 dpi | 24 mm | Untested | |
| PT-P710BT | PT-P750W | No | 180 dpi | 24 mm | Untested | Not usable until Bluetooth or USB is supported. High resolution not confirmed. |
| PT-H500 | PT-H500 | No | 180 dpi | 24 mm | Untested | Not usable until USB is supported. |
| PT-E500 | PT-H500 | No | 180 dpi | 24 mm | Untested | Not usable until USB is supported. |
| PT-P700 | PT-H500 | No | 180 dpi | 24 mm | Untested | Not usable until USB is supported. |
| PT-P900 | PT-P900W | No | 360 dpi | 36 mm | Untested | Not usable until USB is supported. Print position not verified. |
| PT-P900W | PT-P900W | Wi-Fi | 360 dpi | 36 mm | Untested | Print position not verified. |
| PT-P950NW | PT-P900W | Wired and Wi-Fi | 360 dpi | 36 mm | Untested | Print position not verified. |
| PT-P910BT | PT-P900W | No | 360 dpi | 36 mm | Untested | Not usable until Bluetooth or USB is supported. Print position not verified. |
| PT-E310BT | PT-E510 | No | 180 dpi | 24 mm | Untested | Not usable until Bluetooth or USB is supported. Half cut not confirmed. |
| PT-E510 | PT-E510 | No | 180 dpi | 24 mm | Untested | Not usable until USB is supported. |
| PT-E560BT | PT-E510 | No | 180 dpi | 24 mm | Untested | Not usable until Bluetooth or USB is supported. |

Family names the model whose command set the others share. "Print position not verified" means the pin orientation of the 360 dpi print head is taken from documentation, so a label can print shifted across the tape. "High resolution not confirmed" and "Half cut not confirmed" mean the feature is enabled from documentation and not checked on a device.

Templates are stored per tape and resolution (180 or 360 dpi), not per printer model. A template made for 180 dpi prints on any 180 dpi model.

## Unsupported models

stripsmith reads the model from the printer when it is added and refuses a model that has no profile. The message offers a link that opens a GitHub issue with the model name filled in. Reports from owners of untested models, including print results and wrong values, are welcome as issues at <https://github.com/pengi/stripsmith/issues>.
