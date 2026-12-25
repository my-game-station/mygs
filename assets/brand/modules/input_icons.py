"""Generate the MyInput and MyInputV icons with the main MyGS ribbon."""
import sys
import xml.etree.ElementTree as ET

sys.dont_write_bytecode = True
from fold import OUT, write_icon


def ribbon():
    ET.register_namespace('', 'http://www.w3.org/2000/svg')
    group = ET.parse(OUT.parent / 'svg/icon-color.svg').find('{*}g')
    # Keep the embedded gradient IDs and spacing of the approved module SVGs.
    for element in group.iter():
        element.text = element.tail = None
        for key, value in element.items():
            element.set(key, value.replace('mygs-c2-', 'lg-'))
    defs = group.find('.//{*}defs')
    defs.text = '\n '
    for gradient in defs:
        gradient.tail = '\n '
    return ET.tostring(group, encoding='unicode')


BLUE, BG = '#4C8DFF', '#151A21'
PAD = ('M360 330 H664 C740 330 772 370 790 430 L838 600 C858 670 812 712 760 690 '
       'C730 678 712 650 690 620 L664 590 H360 L334 620 C312 650 294 678 264 690 '
       'C212 712 166 670 186 600 L234 430 C252 370 284 330 360 330 Z')


def icon(dy, extra=''):
    mark = f'<svg x="288" y="{352 + dy}" width="214" height="214" viewBox="0 0 360 360">{ribbon()}</svg>'
    body = (f'<g transform="translate(0 {dy})"><path d="{PAD}" fill="none" stroke="{BLUE}" stroke-width="44" stroke-linejoin="round"/>'
            f'<circle cx="612" cy="436" r="26" fill="{BLUE}"/><circle cx="664" cy="494" r="26" fill="{BLUE}"/></g>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024"><rect width="1024" height="1024" rx="225" fill="{BG}"/>'
            f'{body}{mark}{extra}</svg>')


if __name__ == '__main__':
    dash = (f'<path d="M296 386 C296 300 336 262 408 262 H616 C688 262 728 300 728 386" fill="none" stroke="{BLUE}" '
            'stroke-width="36" stroke-linecap="round" stroke-dasharray="70 52" opacity="0.85"/>')
    write_icon('myinput', icon(0))
    write_icon('myinputv', icon(70, dash))
