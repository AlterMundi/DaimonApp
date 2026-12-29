'use strict';
// The page's door for its modules' reads (conversation.js, forView), over a
// view the test names: what ends after it changed neither passes nor refuses.
module.exports=view=>async read=>{
  const asked=view(),check=()=>{if(view()!==asked)throw Object.assign(Error('This conversation changed.'),{ended:true});};
  try{return await read();}finally{check();}
};
