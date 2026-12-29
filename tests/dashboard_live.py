"""Real filesystem notifications: commits, WAL, replacement, heartbeat and cleanup."""
import asyncio
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from dashboard.live import changes
from dashboard.alerts import Receiver

class Live(unittest.IsolatedAsyncioTestCase):
    async def test_cancel_during_source_wakeup_releases_watch_and_subscription(self):
        callbacks=[];unsubscribed=[]
        def subscribe(callback):
            callbacks.append(callback)
            return lambda:unsubscribed.append(True)
        with tempfile.TemporaryDirectory() as directory:
            before=len(os.listdir('/proc/self/fd'))
            source=changes([Path(directory)/'conversation.db'],subscriptions={'conversation':subscribe})
            self.assertTrue(await anext(source))
            pending=asyncio.create_task(anext(source))
            try:
                await asyncio.sleep(0);await asyncio.sleep(0)
                callbacks[0]()
                # Cancel while a ready source wakeup is returning to its owner,
                # rather than assuming cancellation always happens during sleep.
                await asyncio.sleep(0);await asyncio.sleep(0)
                pending.cancel()
                done,_=await asyncio.wait({pending},timeout=1)
                self.assertIn(pending,done,'Source wakeup cannot swallow owner cancellation')
                with self.assertRaises(asyncio.CancelledError):await pending
                self.assertEqual(unsubscribed,[True])
                self.assertLessEqual(len(os.listdir('/proc/self/fd')),before)
            finally:
                if not pending.done():pending.cancel()
                await asyncio.gather(pending,return_exceptions=True)
                await source.aclose()

    async def test_real_changes_and_unrelated_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);db=root/'conversation.db';observer=root/'topics.json'
            conn=sqlite3.connect(db);conn.execute('pragma journal_mode=wal');conn.execute('create table events(n)');conn.commit()
            before=len(os.listdir('/proc/self/fd'))
            source=changes([db,observer],heartbeat=.3)
            self.assertEqual(await anext(source),{'conversation'})
            conn.execute('insert into events values(1)');conn.commit()
            self.assertEqual(await asyncio.wait_for(anext(source),1),{'conversation'})
            temporary=root/'topics.new';temporary.write_text('{}');temporary.replace(observer)
            self.assertTrue(await asyncio.wait_for(anext(source),1))
            (root/'unrelated').write_text('ignore')
            self.assertFalse(await asyncio.wait_for(anext(source),1))
            await source.aclose();conn.close()
            self.assertLessEqual(len(os.listdir('/proc/self/fd')),before)

    async def test_reading_a_source_does_not_invalidate_it(self):
        from dashboard.provider import readonly
        with tempfile.TemporaryDirectory() as directory:
            db=Path(directory)/'conversation.db'
            conn=sqlite3.connect(db);conn.execute('pragma journal_mode=wal');conn.execute('create table events(n)');conn.commit()
            source=changes([db],heartbeat=.4)
            def look():
                reader=readonly(db)
                try:return reader.execute('select count(*) from events').fetchone()[0]
                finally:reader.close()
            async def after():
                changed=await asyncio.wait_for(anext(source),2);return changed,look()
            self.assertEqual(await after(),({'conversation'},0))
            for _ in range(2):self.assertEqual(await after(),(set(),0),'Idle')
            conn.execute('insert into events values(1)');conn.commit()
            self.assertEqual(await after(),({'conversation'},1),'The last write is told, with nothing behind it')
            for _ in range(2):self.assertEqual(await after(),(set(),1),'And then idle again')
            await source.aclose();conn.close()

    async def test_a_commit_that_shows_after_its_write_is_told(self):
        """The whole notice route's parts: the real watcher and look, and a slow commit."""
        from dashboard.provider import StreamLook
        with tempfile.TemporaryDirectory() as directory:
            db=Path(directory)/'conversation.db'
            conn=sqlite3.connect(db);conn.execute('pragma journal_mode=wal')
            conn.execute('create table integrator_stream(seq integer primary key,human_id int)');conn.execute('create table other(n)')
            conn.execute('insert into integrator_stream values(1,100)');conn.commit()
            look=StreamLook(db,100);source=changes([db],heartbeat=1.5,settle=.4)
            async def after():
                changed=await asyncio.wait_for(anext(source),2);return changed,look()
            _,(was,newest)=await after();self.assertEqual(newest,1)
            for _ in range(2):self.assertEqual(await after(),(set(),(was,1)),'Looking makes no notice of its own')
            # What is written and not committed yet: spilled to the WAL, as a slow sync leaves it.
            conn.execute('pragma cache_size=1');conn.execute('pragma cache_spill=1');conn.execute('insert into integrator_stream values(2,100)')
            conn.executemany('insert into other values(?)',[('x'*900,)]*400)
            self.assertEqual(await after(),({'conversation'},(was,1)),'The notice came before the commit')
            wal=(Path(directory)/'conversation.db-wal').stat().st_size;self.assertGreater(wal,100000)
            started=asyncio.get_running_loop().time();self.assertEqual((await after()),(set(),(was,1)))
            self.assertLess(asyncio.get_running_loop().time()-started,1,'Looked at again soon after a write')
            conn.commit();changed,(now,newest)=await after()
            self.assertNotEqual(now,was);self.assertEqual(newest,2)
            self.assertEqual(await after(),(set(),(now,2)));self.assertEqual(await after(),(set(),(now,2)),'And idle again')
            # Of another table or human: a change, but not of the stream.
            conn.execute('insert into integrator_stream values(3,101)');conn.commit()
            changed,(other,newest)=await after();self.assertNotEqual(other,now);self.assertEqual(newest,2)
            conn.close();await source.aclose()
            # The store is replaced by another file: it is that one that is looked at.
            for name in ('conversation.db-wal','conversation.db-shm'):(Path(directory)/name).unlink(missing_ok=True)
            other=Path(directory)/'restored.db';conn=sqlite3.connect(other)
            conn.execute('create table integrator_stream(seq integer primary key,human_id int)');conn.execute('insert into integrator_stream values(9,100)')
            conn.commit();conn.close();before=look()[0];other.replace(db)
            now,newest=look();self.assertNotEqual(now[0],before[0]);self.assertEqual(newest,9)
            db.unlink();self.assertRaises(OSError,look);self.assertIsNone(look.db)

    async def test_existing_alert_tick_invalidates_only_subscribed_views(self):
        class Provider:
            human=100
            binding_bytes=b'fixture'
            def assert_binding(self): pass
            def authorized(self,human): return human==100
        class Client:
            base='https://fixture.invalid'
            fingerprint='fixture'
            calls=0
            def assert_binding(self): pass
            def call(self,*args): self.calls+=1;return {'observers':[]}
            def collection(self,*args,**kwargs): self.calls+=1;return [],False
        class Sender:
            token='fixture'
            def assert_binding(self): pass
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);root.chmod(0o700)
            client=Client()
            receiver=Receiver({'state_dir':str(root),'bot_id':123,'alerts':{
                'receiving_scope':'human','adapter_id':'telegram','deliver':False}},Provider(),client,Sender())
            source=changes([root/'conversation.db'],heartbeat=.3,subscriptions={'alerts':receiver.subscribe})
            self.assertEqual(await anext(source),{'conversation','alerts'})
            self.assertEqual(len(receiver.listeners),1)
            self.assertEqual(client.calls,0,'Subscribing cannot start source observation or model work')
            await asyncio.to_thread(receiver.tick)
            self.assertEqual(await asyncio.wait_for(anext(source),1),{'alerts'})
            self.assertEqual(receiver.snapshot()['state'],'available')
            await source.aclose()
            self.assertEqual(len(receiver.listeners),0,'A disconnected browser must release its receiving subscription')
            await asyncio.to_thread(receiver.tick)
            receiver.close()

if __name__=='__main__':unittest.main()
