package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class JobsScreenTest {
    @Test fun focusGoesToTheNextCardWhenItsCardLeaves() {
        val was = listOf("a", "b", "c")
        assertEquals("c", cardAfter("b", was, listOf("a", "c")))
        // The last one: the card before it.
        assertEquals("b", cardAfter("c", was, listOf("a", "b")))
        // The next one left in the same reading.
        assertEquals("a", cardAfter("b", was, listOf("a")))
        // Still there, gone before, or nothing left to go to: focus stays.
        assertNull(cardAfter("b", was, listOf("b", "a")))
        assertNull(cardAfter("x", was, listOf("a")))
        assertNull(cardAfter("a", listOf("a"), emptyList()))
        assertNull(cardAfter(null, was, listOf("a")))
    }
}
