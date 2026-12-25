package app.mygs.ui

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

class FrostTest {
 @Test fun boxBlurSpreadsAPointEvenly(){
  // One white pixel in a black 5x1 row, radius 1: it spreads to its neighbours as a third each.
  val px=intArrayOf(0xFF000000.toInt(),0xFF000000.toInt(),0xFFFFFFFF.toInt(),0xFF000000.toInt(),0xFF000000.toInt())
  boxBlur(px,5,1,1)
  assertEquals(listOf(0,85,85,85,0),px.map{it and 0xFF})
  assertEquals(0xFF,px[2] ushr 24)
 }

 @Test fun boxBlurRoundsSoDarkFrostIsNotPulledDarker(){
  // A mean of 2/3 is 1, not 0: truncating each of the six passes darkened and banded dark screens.
  val px=intArrayOf(0xFF000000.toInt(),0xFF000000.toInt(),0xFF000002.toInt())
  boxBlur(px,3,1,1)
  assertEquals(1,px[1] and 0xFF)
 }

 @Test fun boxBlurMatchesTheLambdaVersionItReplaced(){
  // The strided passes give exactly what the old (Int,Int)->Int indexed passes gave, edges and a radius past the size included.
  val rnd=java.util.Random(7)
  for((w,h,r) in listOf(Triple(17,9,3),Triple(5,23,6),Triple(1,4,2),Triple(48,27,6))){
   val a=IntArray(w*h){0xFF000000.toInt() or rnd.nextInt(0x1000000)};val b=a.copyOf()
   repeat(3){boxBlur(a,w,h,r);lambdaBoxBlur(b,w,h,r)}
   assertArrayEquals("$w x $h r $r",b,a)
  }
 }

 /** The boxBlur this file replaced, kept as the reference for its output. */
 private fun lambdaBoxBlur(px:IntArray,w:Int,h:Int,r:Int){
  val tmp=IntArray(px.size)
  fun pass(src:IntArray,dst:IntArray,len:Int,lines:Int,at:(Int,Int)->Int){
   val n=2*r+1;val half=n/2
   for(line in 0 until lines){
    var rs=0;var gs=0;var bs=0
    for(k in -r..r){val p=src[at(line,k.coerceIn(0,len-1))];rs+=p shr 16 and 255;gs+=p shr 8 and 255;bs+=p and 255}
    for(i in 0 until len){
     dst[at(line,i)]=(0xFF shl 24) or (((rs+half)/n) shl 16) or (((gs+half)/n) shl 8) or ((bs+half)/n)
     val out=src[at(line,(i-r).coerceIn(0,len-1))];val inn=src[at(line,(i+r+1).coerceIn(0,len-1))]
     rs+=(inn shr 16 and 255)-(out shr 16 and 255);gs+=(inn shr 8 and 255)-(out shr 8 and 255);bs+=(inn and 255)-(out and 255)
    }
   }
  }
  pass(px,tmp,w,h){y,x->y*w+x}
  pass(tmp,px,h,w){x,y->y*w+x}
 }

 @Test fun dimOverMixesTheDimInOnceAndKeepsItOpaque(){
  // Half black over white is mid grey; no dim alpha leaves the copy as it was.
  val px=intArrayOf(0xFFFFFFFF.toInt(),0xFF000000.toInt())
  dimOver(px,0x80000000.toInt())
  assertEquals(listOf(0xFF7F7F7F.toInt(),0xFF000000.toInt()),px.toList())
  val same=intArrayOf(0xFF123456.toInt());dimOver(same,0x00FFFFFF);assertEquals(0xFF123456.toInt(),same[0])
 }
}
