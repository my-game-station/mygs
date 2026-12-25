package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Test

class FrostTest {
 @Test fun menuSitsBesideTheTileOnTheSideWithRoom(){
  // A tile at the left: the menu goes on its right. At the right edge: on its left.
  assertEquals(MenuSide.RIGHT,menuSide(tileLeft=100f,tileRight=400f,menuWidth=300f,screenWidth=1920f,gap=40f))
  assertEquals(MenuSide.LEFT,menuSide(tileLeft=1500f,tileRight=1800f,menuWidth=300f,screenWidth=1920f,gap=40f))
 }
}
