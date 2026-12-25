package app.mygs.receiver

/** Keeps each pad's held stick or hat from moving the overlay's focus until it centres. */
class OverlayStickGuard {
 private val pushed=mutableSetOf<Int>()
 private val settling=mutableSetOf<Int>()

 fun reset(){
  settling.clear()
  settling.addAll(pushed)
 }

 fun blocks(deviceId:Int,pushed:Boolean,overlay:Boolean):Boolean {
  if(pushed)this.pushed.add(deviceId) else this.pushed.remove(deviceId)
  if(!overlay||deviceId !in settling)return false
  if(!pushed)settling.remove(deviceId)
  return true
 }

 fun deviceRemoved(deviceId:Int){
  pushed.remove(deviceId)
  settling.remove(deviceId)
 }
}
