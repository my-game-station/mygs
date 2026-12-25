// Application fixtures for Proton's main.gudl. Node numbers follow insertion order.
use mss_mynav::{
    Action, Element,
    dom::{
        Dom,
        Routine::*,
        Value::{self, *},
    },
    gudl::{MAIN, parse},
};
fn text(s: &str) -> Value {
    Text(s.into())
}
// Check that the assertion depends on this section, even when another
// selector or a toolkit fallback also matches the fixture.
fn without(heading: &str) -> String {
    let start = MAIN.find(heading).unwrap();
    let tail = &MAIN[start + heading.len()..];
    let end = [
        "// APPLICATION:",
        "// Application:",
        "// Toolkit-specific behaviors",
    ]
    .into_iter()
    .filter_map(|m| tail.find(m))
    .min()
    .unwrap();
    format!("{}{}", &MAIN[..start], &tail[end..])
}
macro_rules! app {
    ($name:ident,$heading:literal,[$(($parent:expr,$role:literal,$($k:ident=$v:expr),*)),+],$i:expr,$prop:ident,$value:expr) => {
        #[test]
        fn $name() {
            let evaluate = |source:&str| {
                let mut d = Dom::default();
                $({
                    let node = d.add($parent, &Element {
                        role: $role.into(),
                        visible: true,
                        enabled: true,
                        actions: vec![Action::Click],
                        ..Default::default()
                    });
                    d.set(node,"hwnd_id",text(&node.to_string()));
                    d.set(node,"pid",Num(42.));
                    $(d.set(node,stringify!($k),$v);)*
                })+
                d.evaluate(&parse(source).unwrap(),None);
                d.get($i,stringify!($prop))
            };
            assert_eq!(evaluate(MAIN),$value);
            assert_ne!(evaluate(&without($heading)),$value);
        }
    }
}

app!(
    atelier_ryza,
    "// APPLICATION: Atelier Ryza launcher",
    [(0, "window", class_name = text("KOEI_RYZALAUNCHER_WINDOW"))],
    1,
    manual_buttons,
    Bool(true)
);
app!(
    batman_arkham_asylum,
    "// APPLICATION: Batman Arkham Asylum GOTY launcher",
    [(
        0,
        "custom",
        class_name = text("BmLauncher.ERG_BitmapButton")
    )],
    1,
    pushbutton,
    Bool(true)
);
app!(
    battleye,
    "// APPLICATION: BattlEye installer",
    [
        (0, "window", class_name = text("BIS Setup")),
        (1, "custom", supported = Bool(false))
    ],
    1,
    supported,
    Bool(false)
);
app!(
    bethesda,
    "// APPLICATION: Bethesda Launchers",
    [(0, "dialog",), (1, "image",)],
    1,
    is_bethesda_launcher,
    Bool(true)
);
app!(
    modern_warfare_2,
    "// APPLICATION: Call of Duty: Modern Warfare 2 (2009)",
    [(0, "window", process_name = text("iw4sp"))],
    1,
    manual_buttons,
    Bool(true)
);
app!(
    deadly_premonition,
    "// APPLICATION: Deadly Premonition: The Director's Cut launcher",
    [(0, "dialog", process_name = text("DPLauncher"))],
    1,
    application_supports_gamepad,
    Bool(true)
);
app!(
    disney_bolt,
    "// APPLICATION: Disney Bolt launcher",
    [
        (0, "window", process_name = text("DisneyBolt")),
        (1, "group",),
        (1, "group",),
        (1, "group",),
        (1, "group",),
        (5, "edit", win32_gui_focus = Bool(true))
    ],
    6,
    disable_interactions,
    Bool(true)
);
app!(
    ea_app,
    "// APPLICATION: EA App",
    [(
        0,
        "window",
        uia_class_name = text("eax::services::windowing::QmlView")
    )],
    1,
    poll_children,
    Bool(true)
);
app!(
    embark_studios,
    "// APPLICATION: Embark Studios games (ARC Raiders and THE FINALS)",
    [
        (0, "dialog",),
        (
            1,
            "edit",
            readonly = Bool(true),
            multiline = Bool(true),
            autovscroll = Bool(true),
            autohscroll = Bool(true),
            win32_control_id = Num(1005.)
        )
    ],
    1,
    manual_buttons,
    Bool(true)
);
app!(
    final_fantasy_ix,
    "// APPLICATION: Final Fantasy IX launcher",
    [(
        0,
        "custom",
        application_name = text("FF9_Launcher"),
        automation_id = text("PlayButton")
    )],
    1,
    valid_target,
    Bool(true)
);
app!(
    final_fantasy_vii,
    "// APPLICATION: Final Fantasy VII (2013) launcher",
    [
        (
            0,
            "custom",
            win32_process_name = text("FF7_Launcher"),
            win32_class_name = text("QWidget"),
            win32_window_text = text("Main")
        ),
        (1, "custom",),
        (1, "custom",)
    ],
    3,
    poll_msaa_state,
    Bool(true)
);
app!(
    final_fantasy_remastered,
    "// APPLICATION: Final Fantasy VII and Final Fantasy VIII - Remastered launchers:",
    [(0, "window", class_name = text("FFVIII_Launcher.Setting"))],
    1,
    application_supports_gamepad,
    Bool(true)
);
app!(
    final_fantasy_viii,
    "// APPLICATION: Final Fantasy VIII launcher",
    [(
        0,
        "window",
        win32_process_name = text("FF8_Launcher"),
        win32_class_name = text("QWidget")
    )],
    1,
    poll_msaa_state,
    Bool(true)
);
app!(
    final_fantasy_x,
    "// APPLICATION: Final Fantasy X/X-2 HD Remaster launcher",
    [(
        0,
        "window",
        process_name = text("FFX&X-2_LAUNCHER"),
        winforms_control_type = text(
            "GameLauncher.MainForm, GameLauncher, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null"
        )
    )],
    1,
    child_count,
    Int(7.into())
);
app!(
    final_fantasy_xi,
    "// APPLICATION: Final Fantasy XI launcher",
    [(
        0,
        "dialog",
        win32_process_name = text("polcfg"),
        name = text("Calibrate Gamepad")
    )],
    1,
    application_supports_gamepad,
    Bool(true)
);
app!(
    firefox,
    "// APPLICATION: Firefox",
    [(0, "window", uia_class_name = text("MozillaWindowClass"))],
    1,
    firefox_use_offscreen_menu,
    Bool(true)
);
app!(
    freestyle_football_r,
    "// APPLICATION: FreestyleFootball R",
    [
        (0, "dialog", win32_process_name = text("Launcher")),
        (1, "image",)
    ],
    1,
    freestyle_football_r,
    Bool(true)
);
app!(
    giana_sisters,
    "// APPLICATION: Giana Sisters: Twisted Dreams - Rise of the Owlverlord launcher",
    [(0, "window", win32_process_name = text("GSLauncher"))],
    1,
    application_supports_gamepad,
    Bool(true)
);
app!(
    gnome_shell,
    "// APPLICATION: gnome-shell",
    [(0, "window", application_name = text("gnome-shell"))],
    1,
    is_panel,
    Bool(true)
);
app!(
    gvim,
    "// APPLICATION: GVIM",
    [(
        0,
        "window",
        win32_process_name = text("gvim"),
        class_name = text("Vim")
    )],
    1,
    scrollable,
    Bool(true)
);
app!(
    graze_counter,
    "// APPLICATION: Graze Counter launcher",
    [
        (
            0,
            "window",
            class_name = text("KeyConfig.FormMainUserControl.UserControlPad")
        ),
        (
            1,
            "edit",
            process_name = text("KeyConfig"),
            class_name = text("System.Windows.Forms.TextBox"),
            win32_gui_focus = Bool(true)
        )
    ],
    2,
    disable_interactions,
    Bool(true)
);
app!(
    gumboy,
    "// Application: Gumboy: Crazy Adventures launcher",
    [(
        0,
        "window",
        process_name = text("GumboyCrazyAdventures"),
        win32_class_name = text("TStartForm"),
        win32_gui_active = Bool(true),
        win32_gui_focus = Bool(true)
    )],
    1,
    menu_up_action,
    Run(Key("up".into()))
);
app!(
    hitman_world_of_assassination,
    "// APPLICATION: HITMAN World of Assassination",
    [
        (0, "window", win32_class_name = text("Options_window_class")),
        (
            1,
            "custom",
            process_name = text("Launcher"),
            win32_class_name = text("Static")
        ),
        (2, "button",),
        (1, "scroll_bar", win32_class_name = text("ScrollBar"))
    ],
    2,
    vscroll,
    Node(4)
);
app!(
    kega_fusion,
    "// APPLICATION: Kega Fusion",
    [(
        0,
        "label",
        process_name = text("Fusion"),
        win32_window_text = text("Press A")
    )],
    1,
    disable_interactions,
    Bool(true)
);
macro_rules! menu {
    ($name:ident,$heading:literal,$class:literal,$process:literal) => {
        app!(
            $name,
            $heading,
            [(
                0,
                "window",
                win32_gui_active = Bool(true),
                win32_gui_focus = Bool(true),
                class_name = text($class),
                win32_class_name = text($class),
                process_name = text($process)
            )],
            0,
            action_on_A,
            Run(Key("enter".into()))
        );
    };
}
menu!(
    lara_croft_temple_of_osiris,
    "// APPLICATION: Lara Croft and the Temple of Osiris Launcher",
    "NixxesLC2",
    ""
);
app!(
    lightning_returns,
    "// APPLICATION: LIGHTNING RETURNS: FINAL FANTASY XIII",
    [(
        0,
        "window",
        process_name = text("LRFF13"),
        win32_class_name = text("SQEX.CDev.Engine.Framework.Window")
    )],
    1,
    application_supports_gamepad,
    Bool(true)
);
app!(
    lococycle,
    "// APPLICATION: LocoCycle launcher",
    [(
        0,
        "custom",
        process_name = text("Launcher"),
        class_name = text("BUTTON_64")
    )],
    1,
    confirm_action,
    Run(Click(1, false))
);
menu!(
    hitman_absolution,
    "// APPLICATION: Hitman: Absolution Launcher",
    "Hitman: Absolution",
    ""
);
app!(
    memories_off,
    "// APPLICATION: Memories Off #5 Togireta Film",
    [
        (0, "dialog", name = text("手把設定")),
        (
            1,
            "edit",
            process_name = text("Launcher"),
            focused = Bool(true)
        )
    ],
    2,
    disable_interactions,
    Bool(true)
);
menu!(nixxes, "// APPLICATION: Nixxes Launcher", "TR2NxApp", "");
app!(
    oddworld,
    "// APPLICATION: Oddworld: Stranger's Wrath HD",
    [
        (
            0,
            "dialog",
            process_name = text("Launcher"),
            name = text("Oddworld: Stranger's Wrath HD Controls Configuration")
        ),
        (1, "button", pushlike = Bool(true))
    ],
    2,
    primary_action,
    Run(Release(Box::new(Click(2, false))))
);
app!(
    overlord,
    "// APPLICATION: Overlord launcher",
    [
        (0, "dialog", process_name = text("GamepadConfig")),
        (1, "button", name = text("Clear Mapping")),
        (1, "button", name = text("Scanning"))
    ],
    3,
    disable_interactions,
    Bool(true)
);
app!(
    paradox,
    "// APPLICATION: Paradox Launcher",
    [(
        0,
        "button",
        process_name = text("Paradox Launcher"),
        name = text("GET STARTED"),
        interactable = Bool(true)
    )],
    1,
    target_priority,
    Int(1.into())
);
app!(
    plasmashell,
    "// APPLICATION: plasmashell",
    [
        (0, "application", name = text("plasmashell")),
        (1, "window", id = text("QApplication.PanelView"))
    ],
    2,
    is_panel,
    Bool(true)
);
app!(
    rayman_raving_rabbids,
    "// APPLICATION: Rayman: Raving Rabbids launcher",
    [
        (0, "dialog",),
        (0, "window",),
        (0, "window",),
        (0, "window",),
        (0, "window",),
        (0, "window",),
        (
            0,
            "dialog",
            win32_process_name = text("SettingsApplication")
        )
    ],
    7,
    interactable,
    Bool(false)
);
app!(
    red_faction,
    "// APPLICATION: Red Faction: Armageddon launcher",
    [(
        0,
        "image",
        process_name = text("rf4_launcher"),
        win32_class_name = text("Static")
    )],
    1,
    child_count,
    Int(2.into())
);
app!(
    refrain,
    "// APPLICATION: RefRain - prism memories -",
    [
        (0, "window", class_name = text("RefRainConfig.FrmMain")),
        (
            1,
            "group",
            class_name = text("System.Windows.Forms.GroupBox")
        ),
        (2, "button",)
    ],
    3,
    gamepad_button,
    Bool(true)
);
app!(
    rockstar_installer,
    "// APPLICATION: Rockstar Games Launcher Installer",
    [(
        0,
        "window",
        win32_class_name = text("Rockstar Games Launcher Installer")
    )],
    1,
    application_supports_gamepad,
    Bool(true)
);
app!(
    samurai_aces,
    "// APPLICATION: Samurai Aces III: Sengoku Cannon config tool",
    [
        (0, "dialog",),
        (1, "tab", is_hwnd_tab_control = Bool(true)),
        (
            2,
            "tab_item",
            selected = Bool(true),
            name = text("Joystick Settings")
        ),
        (1, "dialog", width = Num(300.)),
        (
            4,
            "combo_box",
            win32_process_name = text("setting"),
            focused = Bool(true)
        )
    ],
    5,
    disable_interactions,
    Bool(true)
);
app!(
    sonic_4,
    "// APPLICATION: SONIC THE HEDGEHOG 4 Episode II",
    [
        (0, "window",),
        (
            1,
            "custom",
            process_name = text("Launcher"),
            class_name = text("System.Windows.Forms.Panel"),
            winforms_control_name = text("pnlPlayerPage")
        ),
        (
            1,
            "custom",
            class_name = text("System.Windows.Forms.Panel"),
            winforms_control_name = text("pnlSettingsPage")
        )
    ],
    2,
    interactable,
    Bool(false)
);
menu!(
    star_wars_starfighter,
    "// APPLICATION: STAR WARS Starfighter launcher",
    "CltWin:400000:8:abc",
    "Starfighter"
);
app!(
    trails_of_cold_steel,
    "// APPLICATION: The Legend of Heroes: Trails of Cold Steel I through IV config tools",
    [(0, "window", win32_process_name = text("Sen4Launcher"))],
    1,
    application_supports_gamepad,
    Bool(true)
);
menu!(
    thief,
    "// APPLICATION: Thief Launcher",
    "Thief",
    "Shipping-ThiefGame"
);
menu!(
    tomb_raider_2013,
    "// APPLICATION: Tomb Raider (2013) Launcher",
    "Tomb Raider",
    ""
);
app!(
    trine,
    "// APPLICATION: Trine launcher",
    [(0, "window", win32_process_name = text("trine2_launcher"))],
    1,
    application_supports_gamepad,
    Bool(true)
);
app!(
    unity3d,
    "// APPLICATION: Unity3D launchers",
    [
        (0, "dialog",),
        (
            1,
            "tab",
            win32_class_name = text("SysTabControl32"),
            win32_control_id = Num(1016.),
            win32_item_count = Num(2.)
        ),
        (1, "image", win32_control_id = Num(1001.))
    ],
    1,
    is_unity3d_launcher,
    Bool(true)
);
app!(
    vlc,
    "// APPLICATION: VLC",
    [
        (0, "application", name = text("vlc")),
        (1, "layered_pane", spi_application = Node(1))
    ],
    2,
    manual_checkboxes,
    Bool(true)
);
app!(
    windows_taskbar,
    "// APPLICATION: Windows taskbar",
    [(
        0,
        "window",
        is_uia_element = Bool(true),
        uia_class_name = text("Shell_TrayWnd")
    )],
    1,
    manual_buttons,
    Bool(true)
);
app!(
    windows_terminal,
    "// APPLICATION: Windows terminal",
    [(
        0,
        "custom",
        class_name = text("TermControl"),
        interactable = Bool(true),
        scroll_view_width = Num(320.)
    )],
    1,
    target_width,
    Num(320.)
);
app!(
    wix,
    "// APPLICATION: WiX installers",
    [
        (
            0,
            "window",
            class_name = text("WixBurnMessageWindow"),
            win32_gui_active = Bool(true),
            process_name = text("setup")
        ),
        (
            0,
            "window",
            class_name = text("WixStdBA"),
            process_name = text("setup")
        )
    ],
    2,
    toplevel_interactable,
    Bool(true)
);
app!(
    x_blades,
    "// APPLICATION: X-Blades (launcher)",
    [
        (0, "window", class_name = text("GameLauncherWnd")),
        (1, "custom", process_name = text("launcher"))
    ],
    2,
    poll_msaa_state,
    Bool(true)
);
app!(
    xfce4_panel,
    "// APPLICATION: xfce4-panel",
    [
        (0, "panel", application_name = text("xfce4-panel")),
        (1, "filler",)
    ],
    1,
    valid_target,
    Bool(true)
);
app!(
    ys_seven,
    "// APPLICATION: Ys SEVEN launcher",
    [(
        0,
        "button",
        application_name = text("Ys7Launcher"),
        control_id = Num(1022.)
    )],
    1,
    primary_action,
    Run(Release(Box::new(Perform(1, Action::Click))))
);
