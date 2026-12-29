# The MyGS fonts

| Font | Files in [res/font](res/font/) | Use |
| --- | --- | --- |
| MyGS Display | `mygs_display_heavy.ttf` (900), `mygs_display_bold.ttf` (700) | 28 px and up, and the logo |
| MyGS Title | `mygs_title_bold.ttf` (700), `mygs_title_semibold.ttf` (600) | 16 to 28 px: titles and buttons |
| MyGS Text | `mygs_text_bold.ttf` (700), `mygs_text_semibold.ttf` (600), `mygs_text_regular.ttf` (400) | button labels under 16 px |

They cover the same signs as the Nunito Sans files of the desktop app and have the same line height. All digits of a font are equally wide.
The letters themselves have other widths than in Nunito Sans.

The desktop app includes the files by path. The Android apps have copies of the ones they use in
`apps/android/ui-common/src/main/res/font`: the same letters with the line height of Android's Roboto, so that rows keep their height
beside the system's font. The build script writes them too (`ANDROID_FONTS`), and `tools/test_fonts.py` compares them.

`python3 assets/fonts/build.py`, run from the repository root, makes them again from the Nunito Sans files in
`apps/desktop-native/assets/fonts` and writes the same bytes every time. It needs Python 3 with fontTools, shapely and numpy.
After a change, make the logos again too (`assets/brand/README.md`).

Licence: SIL Open Font License 1.1 ([OFL.txt](OFL.txt)), like Nunito Sans, from which they are made. The scripts are MIT.
