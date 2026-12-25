package app.mygs.receiver.tv

/**
 * The remote's Back held while a question's banner is up opens the notifications; it owns nothing else. The press itself
 * always goes on, so a short Back stays exactly Android's; only what is left of a press that opened the list is dropped.
 * From Android 16 the release first comes as the system's own back ([systemBack]), then as a key; before, as a key alone.
 */
internal class QuestionBack{
 enum class Action{PASS,ARM,SWALLOW}
 private enum class Press{NONE,HELD,SPENT}
 private var press=Press.NONE

 /** A Back key; [question] while a question's banner is up and the list could open. ARM: call [held] once the hold is reached. */
 fun key(down:Boolean,repeat:Int,question:Boolean):Action{
  if(down&&repeat==0){
   press=if(question)Press.HELD else Press.NONE
   return if(question)Action.ARM else Action.PASS
  }
  val spent=press==Press.SPENT
  if(!down)press=Press.NONE
  return if(spent)Action.SWALLOW else Action.PASS
 }

 /** The hold is reached: true opens the list, once. A banner gone meanwhile leaves the press a plain Back. */
 fun held(question:Boolean):Boolean{
  if(press!=Press.HELD)return false
  press=if(question)Press.SPENT else Press.NONE
  return question
 }

 /** The system reports a Back: false when it is the release of the press that opened the list. */
 fun systemBack():Boolean{
  if(press==Press.SPENT)return false
  press=Press.NONE
  return true
 }

 /** The window lost focus: the release goes elsewhere. */
 fun reset(){press=Press.NONE}
}
