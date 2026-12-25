package app.mygs.receiver
import android.content.Context
import android.text.InputType
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager

/**
 * A hidden text field for the soft keyboard: committed text goes to [onText] (typed on the host as
 * keys, [InputCapture.typeText]); the keyboard's Enter and Backspace go as text too, since its key
 * press and release can come closer together than one input packet. Nothing is kept here.
 */
class TextEntryView(context:Context):View(context){
 var onText:(String)->Unit={}
 /** The keyboard went away by itself: Back, the field lost the focus, or the keyboard is no longer shown. */
 var onClosed:()->Unit={}
 init{isFocusable=true;isFocusableInTouchMode=true}
 override fun onKeyPreIme(keyCode:Int,e:KeyEvent):Boolean{if(keyCode==KeyEvent.KEYCODE_BACK&&e.action==KeyEvent.ACTION_DOWN)onClosed();return super.onKeyPreIme(keyCode,e)}
 override fun onFocusChanged(gained:Boolean,direction:Int,previous:android.graphics.Rect?){super.onFocusChanged(gained,direction,previous);if(!gained)onClosed()}
 private var imeShown=false
 override fun onApplyWindowInsets(insets:android.view.WindowInsets):android.view.WindowInsets {
  // shortcut: before Android 11 the keyboard's own hide is not seen here; Back and focus loss still end typing.
  if(android.os.Build.VERSION.SDK_INT<30)return super.onApplyWindowInsets(insets)
  val shown=insets.isVisible(android.view.WindowInsets.Type.ime())
  if(imeShown&&!shown&&isFocused)onClosed()
  imeShown=shown
  return super.onApplyWindowInsets(insets)
 }
 override fun onCheckIsTextEditor()=true
 override fun onCreateInputConnection(out:EditorInfo):InputConnection {
  // Visible password: most keyboards then commit each character at once, with no suggestions to compose.
  out.inputType=InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
  out.imeOptions=EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_ACTION_NONE
  return object:BaseInputConnection(this,false){
   private var composing=""
   override fun commitText(text:CharSequence,pos:Int):Boolean{composing="";if(text.isNotEmpty())onText(text.toString());return true}
   override fun setComposingText(text:CharSequence,pos:Int):Boolean{composing=text.toString();return true}
   override fun finishComposingText():Boolean{if(composing.isNotEmpty())onText(composing);composing="";return true}
   override fun performEditorAction(action:Int):Boolean{onText("\n");return true}
   override fun deleteSurroundingText(before:Int,after:Int):Boolean{if(before>0)onText("\b".repeat(before.coerceAtMost(64)));return true}
   override fun sendKeyEvent(e:KeyEvent):Boolean {
    val text=when(e.keyCode){KeyEvent.KEYCODE_DEL->"\b";KeyEvent.KEYCODE_ENTER,KeyEvent.KEYCODE_NUMPAD_ENTER->"\n";KeyEvent.KEYCODE_TAB->"\t";else->return super.sendKeyEvent(e)}
    if(e.action==KeyEvent.ACTION_DOWN)onText(text);return true
   }
  }
 }
 fun open(){requestFocus();imm().showSoftInput(this,0)}
 fun hide(){imm().hideSoftInputFromWindow(windowToken,0)}
 fun close(){hide();clearFocus()}
 private fun imm()=context.getSystemService(InputMethodManager::class.java)
}
