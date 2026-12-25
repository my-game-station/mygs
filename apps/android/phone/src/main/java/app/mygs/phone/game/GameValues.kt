package app.mygs.phone.game

import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.settings.ClientSettings
import app.mygs.core.stream.Phase
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.ui.BasicText
import app.mygs.ui.LinkRow
import app.mygs.ui.SettingSection

/** The title the player is starting or playing, if any. */
fun PhoneApp.playingTitle():Title?=when(val p=player.phase){is Phase.Playing->p.title;is Phase.Starting->p.title;else->null}
/** The game copy the player is starting or playing, if any. */
fun PhoneApp.playingGame():Game?=when(val p=player.phase){is Phase.Playing->p.game;is Phase.Starting->p.game;else->null}

/**
 * [title]'s values to edit for its copy [game]: the playing game's own view ([PhoneApp.playSettings], which each
 * reattach sends) when it is the one playing, so an edit from More reaches the stream; else a fresh view whose changes
 * go to [game]'s host.
 */
fun PhoneApp.valuesFor(title:Title,game:Game):ClientSettings=if(playingTitle()?.key==title.key)playSettings else games.forGame(title,game)

/** The head of a game's own rows: whose values they are. */
@Composable
fun ThisGameHeading()=SettingSection("This game")

/** Under a game's own row: Changed for this game with Reset, which puts back the general setting, or Default. */
@Composable
fun GameRowTag(changed:Boolean,reset:()->Unit){
 if(changed)LinkRow("Changed for this game","Reset",onClick=reset)
 else BasicText("Default",style=Phone.Hint,modifier=Modifier.padding(start=12.dp),maxLines=1)
}

/** Use defaults, last in a game's tab (and in the play panel, last on a tab that holds the game's own values) so the entry focus never lands on it; only while the game has its own values. */
@Composable
fun UseDefaultsRow(custom:Boolean,reset:()->Unit){
 if(custom)LinkRow("Use defaults","",Modifier.padding(top=8.dp)){reset()}
}
