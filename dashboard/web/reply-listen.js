/* Shared Listen control for retained replies. It is presentation only:
 * pressing it hands one exact source to the conversation's existing player,
 * which owns permissions, the pinned voice, synthesis and pause/resume/cancel.
 * Nothing is synthesized before the person presses Listen. */
(() => {
  const states={
    listen:{text:'Listen',title:'Listen to this reply'},
    resume:{text:'Resume audio',title:'Resume from the saved word or segment boundary; part of a word may repeat'},
    skip:{text:'Skip',title:'Skip the rest of this reply and continue the queue'}
  };
  function apply(button,state,label){
    const selected=Object.hasOwn(states,state)?state:'listen',value=states[selected];
    button.textContent=value.text;button.title=value.title;button.dataset.listenState=selected;
    if(label)button.setAttribute('aria-label',label(value.text));
  }
  function create({className,label,onClick}={}){
    const button=document.createElement('button');button.type='button';
    if(className)button.className=className;
    apply(button,'listen',label);
    if(onClick)button.addEventListener('click',onClick);
    return button;
  }
  window.ReplyListen={create,apply,states};
})();
