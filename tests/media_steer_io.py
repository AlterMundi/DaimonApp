#!/usr/bin/env python3
"""Direct forwarded media reaches an active native turn; zero live/model calls."""
import base64
import hashlib
import pathlib
import sys
import time
import continuity_observation
from routing_io import Routing

PNG=base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jQ1cAAAAASUVORK5CYII=')

class Media(Routing):
    continuity_round_trip=True # M1: J3 ends with a continuity round trip (core-spec §2.1).
    def outcome(self,update,topic=7):
        """The engine-neutral outcome of a Telegram original, read from its continuity bundle."""
        return continuity_observation.telegram_outcome(self.binary,self.root/'state.sqlite',update,topic)
    def turns(self,topic=7):
        return continuity_observation.turns(self.binary,self.root/'state.sqlite',topic)
    def __init__(self,binary,mode):
        self.media_mode=mode
        self.media_packets=[]
        super().__init__(binary)
        self.media_files={'capture.png':PNG}
    def photo(self):
        with self.lock:
            self.sequence+=1
            ident=self.sequence
            self.sent_originals=getattr(self,'sent_originals',[])+[(ident,7,100)]
            self.updates.append({'update_id':ident,'message':{
                'message_id':ident,'message_thread_id':7,
                'from':{'id':100,'is_bot':False,'first_name':'Human'},
                'chat':{'id':100,'type':'private'},'caption':'Inspect this forwarded screenshot now.',
                'forward_origin':{'type':'hidden_user','date':100,'sender_user_name':'Synthetic original'},
                'photo':[{'file_id':'capture.png','file_unique_id':'fixture-image','width':1,'height':1,'file_size':len(PNG)}]}})
            return ident
    def handle_extra_rpc(self,message,send):
        params=message.get('params',{})
        if message.get('method')=='turn/steer' and any(p.get('type')=='localImage' for p in params.get('input',[])):
            self.media_packets.append(params)
            path=pathlib.Path(next(p['path'] for p in params['input'] if p.get('type')=='localImage'))
            assert hashlib.sha256(path.read_bytes()).digest()==hashlib.sha256(PNG).digest()
            if self.media_mode=='rejected':
                send({'id':message['id'],'error':{'code':-32600,'message':'Synthetic definite rejection'}})
                return True
            if self.media_mode=='uncertain':return True
        return super().handle_extra_rpc(message,send)

def qualify(binary,mode):
    j=Media(binary,mode)
    try:
        j.prepare(telegram_ingress=False);j.allow_native_launch=True
        j.admit('Hold this existing direct turn.',topic=7)
        j.wait(lambda:len(j.packets.get('native-topic-7',[]))==1)
        initial=j.turns()
        update=j.photo()
        j.wait(lambda:len(j.media_packets)==1)
        media=j.media_packets[0]
        path=pathlib.Path(next(p['path'] for p in media['input'] if p.get('type')=='localImage'))
        assert media['expectedTurnId']==j.runs['native-topic-7']
        assert path.exists()
        assert 'Inspect this forwarded screenshot now.' in media['input'][0]['text']
        assert str(path) in media['input'][0]['text']
        if mode=='rejected':
            j.wait(lambda:j.has('Files downloaded and queued',7))
            assert path.exists(),'Definite rejection deleted the queued input'
            j.answer(7,'First execution finished.')
            j.wait(lambda:j.turns()==initial+1)
            j.wait(lambda:len(j.packets['native-topic-7'])==2)
            assert path.exists(),'Fallback lost the exact downloaded file'
            assert any(p.get('type')=='localImage' and p['path']==str(path) for p in j.packets['native-topic-7'][-1]['input'])
            j.answer(7,'Queued image processed.')
        elif mode=='uncertain':
            j.wait(lambda:j.outcome(update)=='uncertain',seconds=15)
            assert path.exists()
            assert j.turns()==initial,'Uncertain media was replayed'
            # Native completion is deliberately absent; disconnect retains input.
            j.stop()
            assert path.exists(),'Unknown native completion deleted input'
            # J3 (core-spec §2.1, review B2): the steer's acknowledgement was
            # lost. After a restart it is neither offered again nor dropped: it
            # stays uncertain for the human, and no turn replays it.
            steers=len(j.media_packets)
            j.start()
            j.wait(lambda:j.outcome(update)=='uncertain')
            time.sleep(3)
            assert len(j.media_packets)==steers,'The unacknowledged steer was offered again'
            assert not any(r.get('method')=='turn/start' and any(p.get('type')=='localImage' for p in r.get('params',{}).get('input',[])) for r in j.rpc),'The unacknowledged steer was replayed as a turn'
            assert j.outcome(update)=='uncertain','The unacknowledged steer was dropped'
            print('PASS uncertain media retained without replay or file deletion, also across a restart')
            return
        else:
            j.wait(lambda:j.outcome(update)=='in_flight')
            j.admit('This later text describes the same screenshot.',topic=7)
            j.wait(lambda:len(j.packets['native-topic-7'])==3)
            assert path.exists(),'Later steering retired the file too early'
            assert j.turns()==initial,'Accepted photo created an extra turn'
            j.answer(7,'Image and follow-up processed in the same execution.')
        j.idle();j.wait(lambda:not path.exists())
        assert not j.errors,j.errors
        print('PASS '+mode+' direct forwarded image: exact bytes, active-turn delivery or definite-rejection fallback, and completion cleanup')
    finally:j.close()

if __name__=='__main__':
    for mode in ('accepted','rejected','uncertain'):qualify(str(pathlib.Path(sys.argv[1]).resolve()),mode)
