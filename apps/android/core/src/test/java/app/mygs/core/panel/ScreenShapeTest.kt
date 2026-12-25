package app.mygs.core.panel

import org.junit.Assert.assertEquals
import org.junit.Test

class ScreenShapeTest {
    @Test
    fun aWidePhoneGetsItsOwnShape() {
        val phone = 2412 to 1080
        assertEquals("1608x720", shapedForScreen("1280x720", phone))
        for (size in listOf("1920x1080", "2560x1440", "3840x2160")) assertEquals(size, "current", shapedForScreen(size, phone))
    }

    @Test
    fun aSixteenByNineScreenKeepsTheSizes() {
        val tv = 1920 to 1080
        assertEquals("1280x720", shapedForScreen("1280x720", tv))
        assertEquals("current", shapedForScreen("1920x1080", tv))
        assertEquals("1280x720", shapedForScreen("1280x720", 3840 to 2160))
        assertEquals("2560x1440", shapedForScreen("2560x1440", 3840 to 2160))
    }

    @Test
    fun oddRoundingStaysEven() {
        assertEquals("1596x718", shapedForScreen("1278x718", 2400 to 1080))
        assertEquals("current", shapedForScreen("1920x1080", 1921 to 1081))
        assertEquals("current", shapedForScreen("current", 2412 to 1080))
        assertEquals("1920x1080", shapedForScreen("1920x1080", null))
    }
}
