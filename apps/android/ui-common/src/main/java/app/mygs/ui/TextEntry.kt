package app.mygs.ui

import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import app.mygs.core.stream.StreamPlayer
import app.mygs.receiver.TextEntryView
import app.mygs.receiver.PointerCapture

/**
 * The soft keyboard over the stream: a hidden field that opens when [StreamPlayer.keyboardAsked] rises; what it commits is typed on the host.
 * [captured] takes the mouse's motion while the stream holds it captured: the field takes the focus, and the capture follows the focus.
 */
@Composable
fun TextEntry(player:StreamPlayer,captured:((android.view.MotionEvent)->Boolean)?=null){
 val view=remember{arrayOfNulls<TextEntryView>(1)}
 AndroidView({ctx->TextEntryView(ctx).also{it.onText=player::type;it.onClosed={player.typing=false};view[0]=it}},Modifier.size(1.dp))
 // Only a rise on this screen: the count outlives a stream, and an earlier stream's keyboard must not open at the next one's start.
 val before=remember{player.keyboardAsked}
 // After a frame: the overlay closing must not take the focus back from the field.
 LaunchedEffect(player.keyboardAsked){if(player.keyboardAsked>before){withFrameNanos{};if(player.menu)return@LaunchedEffect;view[0]?.let{it.open();player.typing=true;if(captured!=null)PointerCapture.set(it,true,captured)}}}
 // Typing ended (the controller's B, Back, the keyboard hid): only the keyboard goes; the field keeps the focus and so the captured mouse.
 LaunchedEffect(player.typing){if(!player.typing)view[0]?.takeIf{it.isFocused}?.hide()}
 LaunchedEffect(player.menu){if(player.menu)view[0]?.let{it.close();PointerCapture.set(it,false){false}}}
}

/** The clipboard's text, if it holds any. */
fun clipboardText(ctx:Context):String?=ctx.getSystemService(ClipboardManager::class.java)?.primaryClip
 ?.takeIf{it.itemCount>0}?.getItemAt(0)?.coerceToText(ctx)?.toString()?.takeIf{it.isNotEmpty()}
