package app.mygs.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import app.mygs.core.library.Game
import app.mygs.core.library.LibraryModel
import app.mygs.core.library.OpenedGame

/**
 * Tells [game]'s host, once, that the owner has the page of the title [key] open on it ([LibraryModel.opened]), and that they
 * left it ([LibraryModel.left]) unless [playing]: a game that starts closes its page too. [open] is read here alone, so its changes redraw nothing.
 */
@Composable
fun TellOpened(model:LibraryModel,key:String,game:Game,playing:()->Boolean,open:()->Boolean={true}){
 val opened=remember(key){OpenedGame()}
 val online=model.online(game.hostId)
 val leave={val told=opened.left();if(!playing())told.forEach(model::left)}
 LaunchedEffect(opened,game.hostId,game.id,game.installed,online){snapshotFlow(open).collect{if(!it)leave() else if(opened.open(game,online))model.opened(game)}}
 DisposableEffect(opened){onDispose(leave)}
}
