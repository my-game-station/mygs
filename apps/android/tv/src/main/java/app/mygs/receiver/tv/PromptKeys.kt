package app.mygs.receiver.tv

/**
 * Where a controller's key goes while an in-play prompt shows on the TV (the Native fallback, the resolution question):
 * to the prompt, which moves with the d-pad, chooses with A and answers B, and never to the game. A press that began
 * before the prompt is swallowed on its release, so B held in the game does not answer No; a press that answered the
 * prompt is swallowed until its release once the prompt has closed, so the game never gets half of it.
 */
class PromptKeys {
 enum class Route{
  /** The stream's own rules: the game gets it. */
  GAME,
  /** The prompt's screen gets it. */
  PROMPT,
  /** Nobody gets it. */
  SWALLOW,
 }
 private val held=HashSet<Pair<Int,Int>>()
 /** A controller key [code] of [device], [down] or up, while [prompting] or not. */
 fun route(prompting:Boolean,device:Int,code:Int,down:Boolean):Route {
  val key=device to code
  if(prompting)return if(down){held+=key;Route.PROMPT} else if(held.remove(key))Route.PROMPT else Route.SWALLOW
  if(key !in held)return Route.GAME
  if(!down)held.remove(key)
  return Route.SWALLOW
 }
 /** The stream stopped: nothing is held for a prompt. */
 fun clear()=held.clear()
}
