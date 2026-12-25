"""Generate About.svelte's three text roles with the existing Nunito Sans generator.

Run python3 -IB faces.py <@fontsource-variable/nunito-sans directory>.
The bundled static instances use the same OFL as assets/fonts/OFL.txt.
"""
import importlib.util
from pathlib import Path
import sys

here = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("fonts", here.parents[3] / "tools/fonts.py")
fonts = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fonts)
fonts.TRACKING = {
    "AboutHeading": (800, 28, 28 * 0.04),
    "AboutLabel": (700, 12, 12 * 0.08),
    "AboutCredit": (900, 14, 0),
}
fonts.EXTRA = (700, 800, 900)
fonts.FACES = [(weight, 400, name) for name, (weight, _, _) in fonts.TRACKING.items()]
fonts.main(Path(sys.argv[1]), here)
