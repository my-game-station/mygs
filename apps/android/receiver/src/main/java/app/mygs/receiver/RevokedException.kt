package app.mygs.receiver

import java.io.IOException

/** A feature call failed because the host removed this device. Offer to pair again. */
class RevokedException(message:String):IOException(message)
