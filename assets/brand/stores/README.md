# Store and emulator logos

One set for the desktop, the phone and the TV, in the style of the platform logos next door.
Each comes in four styles: `-trace` (lines), `-flat` (two to five fixed tones, white to black), `-grey` (grey with a
gradient) and `-color`. The apps show the colour one, and for a game that is not installed one without colour, in this style:

| Style | Logos |
| --- | --- |
| Flat | Steam, GOG, KytyPS5, AstroPort |
| Grey | Epic Games, Amazon Games |

`python3 stores.py` writes the SVGs. After a change also run `python3 apps/android/tools/generate_icons.py --logos`
(the phone's and the TV's vectors) and `apps/desktop-native/tools/icon-pixels.mjs source/`.

| Logo | From | Rights |
| --- | --- | --- |
| Steam | `marks/steam.svg`, Wikimedia Commons, File:Steam_icon_logo.svg, 1 December 2026 | Trademark of Valve |
| Epic Games | `marks/epicgames.svg`, Simple Icons (CC0) | Trademark of Epic Games |
| GOG | `marks/gog.svg`, Wikimedia Commons, File:GOG.com_logo_white.svg, 12 December 2026 | Trademark of GOG |
| Amazon Games | `marks/amazon.svg`, Wikimedia Commons, File:Amazon_Games_logo.svg, 12 December 2026 | Trademark of Amazon |
| KytyPS5 | drawn after the [project's icon](https://kytyps5.github.io/images/project-icon.svg) | the project's own rights |
| AstroPort | our own robot with the MyGS mark | MIT |

The four stores' shapes are their owners' marks in colours of ours. They only name the store a game comes from;
no endorsement or affiliation is implied, and the MIT licence does not cover them.
