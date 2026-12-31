"""Optional public GPT-Live WebRTC admission and trusted sideband.

Public project access is independent of Codex login/voice entitlement. Browser
messages never authorize tools or supply trusted transcripts, instructions or
provider commands. The current native/provider modes and their work stay intact.
"""
import asyncio
from anyio import CancelScope
from contextlib import suppress
import json
import logging
from pathlib import Path
import re
import secrets
import threading
import time

NATIVE_CONTEXT_DRAIN_SECONDS=50

from fastapi import HTTPException, Request, WebSocket
from starlette.websockets import WebSocketDisconnect
from starlette.requests import ClientDisconnect
from .media_retention import RetentionUnavailable

from .codex_voice import AvatarVoiceLease, CodexVoiceUnavailable
from .live_transcription import bind_voice_actor
from .openai_live import OpenAILive, LiveUnavailable, session_spec
from .openai_live_visits import LiveCreations
from .openai_live_context import TOOL, NAME, serve_context
from .openai_live_originals import enroll_original
from .openai_live_seals import request_seal, accept_seal
from .openai_live_native_backend import (NativeReturnNeedsReview, observed_return_delegations,
    prepare_native, return_next_native_part)
from .openai_live_native_session import PublicLiveSessionContext
from .native_context import ResumePending
from .provider import Provider, ProviderUnavailable, VoiceStorageFull
from scripts.speech_render import private_bytes, RenderError, route, admit_live_model


def _startup_failure_code(error):
    if isinstance(error,ResumePending):return 'context_pending'
    if isinstance(error,TimeoutError):return 'timeout'
    if isinstance(error,WebSocketDisconnect):return 'client_disconnected'
    if isinstance(error,VoiceStorageFull):return 'recording_storage_full'
    if isinstance(error,ProviderUnavailable):return 'native_unavailable'
    if isinstance(error,LiveUnavailable):return 'unavailable'
    if isinstance(error,ValueError):
        return {
            'Current integrating original changed':'context_changed',
            'Current integrating result changed':'context_changed',
            'Current integrating result cursor changed':'context_changed',
            'Public Live session configuration exceeds its bound':'startup_bound',
            'Current integrator context needs semantic preparation':'context_pending',
            'Latest integrating source needs semantic preparation before voice':'context_pending',
            'Latest integrator message needs semantic preparation before voice':'context_pending',
        }.get(str(error),'invalid_state')
    return 'transport_unavailable'


def install(app, config, provider, authorize, origins):
    selected = config.get('openai_live', {})
    if selected.get('enabled') is not True:return False
    backend_mode=selected.get('backend_mode','responses')
    if backend_mode not in ('responses','native'):raise ValueError('Select an explicit public Live backend')
    native_backend=backend_mode=='native'
    prior_visit_context=selected.get('prior_visit_context',True)
    if type(prior_visit_context) is not bool:
        raise ValueError('Select whether Avatar can use previous visit context')
    if (set(selected)-{'enabled','api_key_file','identity_file','native_identity_file','backend_instructions_file',
            'backend_model','backend_tools','session_options','backend_options','continuous_renewal',
            'delegation_options','session_seconds','resume_mode','conversation_context','native_originals','source_seals','backend_mode','native_backend_enabled','default_native','match_conversation_voice','prior_visit_context','model'}
            or any(not isinstance(selected.get(key),str) or not Path(selected[key]).is_absolute()
                   for key in (('api_key_file','identity_file') if native_backend else ('api_key_file','identity_file','backend_instructions_file')))
            or type(selected.get('session_seconds',600)) is not int
            or not 300 <= selected.get('session_seconds',600) <= 600):
        raise ValueError('Select owner-configured public GPT-Live and bounded capture')
    # Unset selects gpt-live-1.1; a deprecated model only by explicit choice.
    model=admit_live_model(selected.get('model'))
    instructions=private_bytes(selected['identity_file'],8192).decode()
    continuous_renewal=selected.get('continuous_renewal',False)
    if type(continuous_renewal) is not bool:raise ValueError('Select explicit continuous native voice renewal')
    native_enabled=selected.get('native_backend_enabled',False)
    if type(native_enabled) is not bool:raise ValueError('Select an explicit native voice choice')
    native_file=selected.get('native_identity_file')
    if native_file is not None and (not isinstance(native_file,str) or not Path(native_file).is_absolute()):
        raise ValueError('Select an absolute owner native voice brief')
    native_instructions=instructions
    if native_file is not None and (native_backend or native_enabled):
        native_instructions=private_bytes(native_file,8192).decode()
    match_voice=selected.get('match_conversation_voice',False)
    if type(match_voice) is not bool:raise ValueError('Select explicit shared Conversation voice delivery')
    def conversation_delivery():
        if 'speech_openai' not in config:
            from .voice_studio import configured_local_profiles
            if configured_local_profiles(config, fallback=getattr(app.state, 'configured_local_profiles', None)):
                return ''
        reading=route(Path(config['speech_openai']['binding']))
        output_voice=selected.get('session_options',{}).get('audio',{}).get('output',{}).get('voice')
        if reading['provider']!='openai-realtime' or reading['voice']!=output_voice:
            raise ValueError('Match Avatar to the selected Conversation default voice')
        return reading.get('instruction','').strip()

    initial_delivery=conversation_delivery() if match_voice else None
    backend=None if native_backend else private_bytes(selected['backend_instructions_file'],8192).decode()
    context=selected.get('conversation_context',False)
    if type(context) is not bool:raise ValueError('Select owner conversation-context access')
    native_originals=selected.get('native_originals',False)
    if type(native_originals) is not bool:raise ValueError('Select explicit native original retention')
    source_seals=selected.get('source_seals',native_backend)
    if type(source_seals) is not bool or source_seals and native_originals:
        raise ValueError('Select explicit source sealing before native enrollment, never both upload paths')
    tools=[] if native_backend else list(selected.get('backend_tools',()))
    if any(isinstance(tool,dict) and tool.get('name')==NAME for tool in tools):
        raise ValueError('Conversation reader name belongs to the owning adapter')
    if native_backend and (context or not source_seals):
        raise ValueError('Native backend requires source seals and uses native context, not Responses tools')
    if context:tools.append(TOOL)
    options={'session_options':selected.get('session_options'),'delegation_options':selected.get('delegation_options'),'model':model}
    spec=(session_spec(native_instructions,client_delegation=True,**options) if native_backend else
        session_spec(instructions, backend_model=selected.get('backend_model'),
            backend_instructions=backend, backend_tools=tools,backend_options=selected.get('backend_options'),**options))
    if 'format' in spec.get('audio',{}):raise ValueError('WebRTC negotiates its audio format')
    resume=selected.get('resume_mode','fresh')
    if resume not in ('fresh','stored_fork') or resume=='stored_fork' and spec.get('store') is not True:
        raise ValueError('Stored continuation requires explicit storage configuration')
    if native_backend and resume!='fresh':
        raise ValueError('Native client renewal needs its sourced continuation integration; no silent mode fallback')
    if native_enabled and (native_originals or resume!='fresh'):
        raise ValueError('The additional native choice requires fresh, sealed-source visits')
    native_spec=session_spec(native_instructions,client_delegation=True,**options) if native_enabled else None
    configured_native,configured_spec,configured_seals=native_backend,spec,source_seals
    seconds=selected.get('session_seconds',600)
    history=LiveCreations(Path(config['state_dir'])/'public-live-visits')
    uploads=asyncio.Semaphore(2)
    context_slots=asyncio.Semaphore(2)

    async def http_owner(request, *, write=False):
        session=await authorize(request)
        if dict(session).get('scope')=='monitor_readonly':raise HTTPException(403,'Voice interaction access required')
        if write and (request.headers.get('origin') not in origins or not secrets.compare_digest(
                request.headers.get('x-dashboard-csrf',''),session['csrf'])):
            raise HTTPException(403,'Fresh voice action token required')
        binding=request.headers.get('x-voice-binding','')
        value=await asyncio.to_thread(provider.presentation,'input list 9223372036854775807 after')
        if not re.fullmatch('[a-f0-9]{64}',binding) or value.get('binding')!=binding:
            raise HTTPException(409,'Voice conversation binding changed')
        return session,binding

    @app.get('/api/interaction/voice/gpt-live/visits')
    async def visits(request:Request,before:str|None=None,entry_check:bool=False):
        session,binding=await http_owner(request)
        try:
            if entry_check:
                if before is not None or not (configured_native or native_enabled):
                    raise ValueError('Native voice entry is unavailable')
                owner=await asyncio.to_thread(provider.public_live_binding,binding)
                replacement=await asyncio.to_thread(history.replacement_offer,session['human'],owner)
                await http_owner(request)
                return {'binding':binding,'replacement':replacement}
            return await asyncio.to_thread(history.visits,session['human'],binding,before=before)
        except (OSError,ValueError,RenderError):raise HTTPException(409,'Voice history page unavailable') from None

    @app.get('/api/interaction/voice/gpt-live/visits/{visit}')
    async def status(visit:str,request:Request):
        session,binding=await http_owner(request)
        try:
            value=await asyncio.to_thread(history.owned,visit,session['human'],binding)
            # SDP/owner internals are unnecessary for a recovery/status read.
            return {key:value[key] for key in ('id','created_at','state','backend_mode','recordings','delegations','finalization','latest_usage') if key in value}
        except (OSError,ValueError,RenderError):raise HTTPException(404,'Voice visit unavailable') from None

    @app.get('/api/interaction/voice/gpt-live/visits/{visit}/events')
    async def sources(visit:str,request:Request,after:int=0,revision:str|None=None):
        session,binding=await http_owner(request)
        try:return await asyncio.to_thread(history.source_page,visit,session['human'],binding,after=after,revision=revision)
        except (OSError,ValueError,RenderError):raise HTTPException(409,'Voice source page unavailable') from None

    @app.post('/api/interaction/voice/gpt-live/visits/{visit}/recordings/{ordinal}')
    async def original(visit:str,ordinal:int,request:Request):
        session,binding=await http_owner(request,write=True)
        capture_stop=request.headers.get('x-voice-capture-stop')
        if capture_stop not in (None,'interrupted_prefix'):raise HTTPException(400,'Unknown recording provenance')
        if not 0<=ordinal<32:raise HTTPException(400,'Recording index exceeds bound')
        stage='admission'
        async def failed(status,code):
            # Technical owner record only: no exception text/audio/URL, no new
            # source authority, retry or failure of the original failure path.
            with suppress(OSError,ValueError,RenderError):
                await asyncio.to_thread(history.recording_failure,visit,session['human'],
                    binding,ordinal,stage,status,code)
        try:
            if uploads.locked():raise HTTPException(429,'Two voice originals are being retained')
            async with uploads:
                await asyncio.to_thread(history.owned,visit,session['human'],binding)
                stage='body'
                data=bytearray()
                async for part in request.stream():
                    if len(data)+len(part)>120*32000+44:raise HTTPException(413,'Voice original exceeds bound')
                    data.extend(part)
                fresh,current=await http_owner(request,write=True)
                if fresh['human']!=session['human'] or current!=binding:raise HTTPException(403,'Voice audience changed')
                stage='retention'
                receipt=await asyncio.to_thread(history.recording,visit,session['human'],binding,ordinal,bytes(data),provider,capture_stop=capture_stop)
                result={'visit':visit,'binding':binding,'recording':receipt}
                if native_originals:
                    stage='native_enrollment'
                    owner=await asyncio.to_thread(provider.public_live_binding,binding)
                    result['native_original']=await asyncio.to_thread(enroll_original,history,visit,session['human'],owner,ordinal,provider)
                return result
        except HTTPException as error:
            await failed(error.status_code,'http_error');raise
        except ClientDisconnect:
            await failed(499,'client_disconnected');raise
        except RetentionUnavailable:
            await failed(507,'storage_unavailable')
            raise HTTPException(507,'Original storage is unavailable; keep the same local audio') from None
        except (OSError,ValueError,RenderError,ProviderUnavailable) as error:
            await failed(409,'native_unavailable' if isinstance(error,ProviderUnavailable)
                         else 'io_error' if isinstance(error,OSError) else 'invalid_state')
            raise HTTPException(409,'Original not confirmed; keep the same local audio') from None

    @app.websocket('/api/interaction/voice/gpt-live')
    async def live(socket:WebSocket):
        native_backend,spec,source_seals=configured_native,configured_spec,configured_seals
        if socket.headers.get('origin') not in origins:
            await socket.close(code=1008);return
        await socket.accept()
        lease=sideband=creating=read_browser=read_provider=preparing=returning=syncing=None
        native_context=None;context_operations=set();context_syncs=set()
        owner_cleanup_finished=False;renewal_requested=False;provider_closed=False;context_closed=False
        def release_owner_if_settled(_=None):
            if (owner_cleanup_finished and lease is not None and not context_operations and not context_syncs
                    and all(task is None or task.done() for task in (creating,preparing,returning,syncing))):
                lease.release()
                return True
            return False
        pre_offer_closed=False
        result_index=0;result_poll=0
        held_returns=set()
        preparation_stopped=threading.Event()
        visit=human=binding=None;meta={};startup_stage=None
        admitted=False;closing=False;close_deadline=None;native_failure=False;returns_unavailable=False
        browser_gone=False
        async def message(limit):
            raw=await socket.receive_text()
            if len(raw.encode())>limit:raise ValueError('Public voice control exceeds bound')
            value=json.loads(raw)
            if not isinstance(value,dict):raise ValueError('Select one public voice action')
            return value
        async def send(value):
            nonlocal browser_gone
            if browser_gone:
                return
            await recheck()
            try:
                await asyncio.wait_for(socket.send_json(value),3)
            except (WebSocketDisconnect, TimeoutError):
                if not closing:
                    raise
                browser_gone=True
        async def current_owner():
            if await asyncio.to_thread(provider.public_live_binding,binding)!=owner:
                raise ValueError('Public voice owner changed')
        async def context_operation(function,*args):
            await recheck();await current_owner()
            await asyncio.wait_for(context_slots.acquire(),2)
            task=asyncio.create_task(asyncio.to_thread(function,*args))
            context_operations.add(task)
            from .voice_admission import hold_voice_task
            hold_voice_task(socket.scope,task)
            def done(future):
                context_slots.release();context_operations.discard(future)
                if not future.cancelled():future.exception()
                release_owner_if_settled()
            task.add_done_callback(done)
            result=await asyncio.wait_for(asyncio.shield(task),18)
            await recheck();await current_owner()
            return result
        async def synchronize_context():
            task=asyncio.current_task();context_syncs.add(task)
            from .voice_admission import hold_voice_task
            hold_voice_task(socket.scope,task)
            def done(future):
                context_syncs.discard(future)
                if not future.cancelled():future.exception()
                release_owner_if_settled()
            task.add_done_callback(done)
            return await native_context.sync()
        async def begin_close():
            nonlocal closing,close_deadline
            if closing:return
            preparation_stopped.set()
            if native_context is not None:native_context.stop_updates()
            closing=True;close_deadline=asyncio.get_running_loop().time()+30
            await asyncio.to_thread(history.end_capture,visit,human,binding)
            await send({'type':'finishing','id':visit,**({'message':
                'Finishing voice; this native request needs review. Originals are kept.'} if native_failure else {})})
        async def close_before_offer(action):
            nonlocal pre_offer_closed
            if action.get('type')!='close' or set(action)-{'type','reason'}:
                raise ValueError('Select an explicit close before the WebRTC offer')
            reason=action.get('reason','explicit_stop')
            if not isinstance(reason,str) or reason not in history.close_reasons-{'transport_renewal'}:
                raise ValueError('Select a known voice close diagnostic')
            await recheck();await current_owner()
            if native_context is not None:native_context.stop_updates()
            await asyncio.to_thread(history.end_capture,visit,human,binding)
            with suppress(OSError,ValueError,RenderError):
                await asyncio.to_thread(history.record_close_reason,visit,human,owner,reason)
            pre_offer_closed=True
        try:
            async with asyncio.timeout(seconds+60):
                meta=await asyncio.wait_for(message(8192),5)
                if set(meta)-{'id','binding','csrf','authorization','backend','replacement','voice_continuation','voice_start','renewal'} or not all(isinstance(meta.get(k),str) for k in ('id','binding','csrf')):
                    raise ValueError('Select one public voice admission')
                if 'voice_start' in meta and (meta['voice_start']!='new' or meta.get('voice_continuation') or meta.get('replacement')):
                    raise ValueError('Select a new voice conversation or its exact continuation')
                if 'backend' in meta:
                    if meta['backend']!='native' or not (configured_native or native_enabled):
                        raise ValueError('This public voice backend is not enabled')
                    native_backend,spec,source_seals=True,native_spec or configured_spec,True
                if meta.get('renewal') is not None and not (continuous_renewal and native_backend):
                    raise ValueError('Continuous native renewal is not selected')
                visit=history._ident(meta['id']);binding=meta['binding']
                session,recheck,actor=await bind_voice_actor(provider,authorize,socket,meta,require_voice=False)
                if dict(session).get('scope')=='monitor_readonly':raise HTTPException(403,'Voice interaction access required')
                human=session['human']
                if not meta.get('renewal'):
                    directory=Path(str(provider.receiver['db_path'])+'.voice')
                    # Even the minimum canonical PCM WAV needs a free slot.
                    # The upload rechecks actual bytes under its existing lock.
                    await asyncio.to_thread(Provider.check_voice_capture_capacity,directory,46)
                if native_backend and callable(getattr(provider,'prepare_native_voice',None)):
                    await asyncio.to_thread(provider.prepare_native_voice,binding)
                    await recheck()
                owner=await asyncio.to_thread(provider.public_live_binding,binding)
                if native_backend:
                    caps=await asyncio.to_thread(provider.presentation,'input voice capabilities')
                    if (caps.get('binding')!=binding or caps.get('foreground_live_window')!='journal-input/v1'
                            or caps.get('voice_available') is not True
                            or any(caps.get(k)!='v1' for k in ('foreground_context','foreground_resume','foreground_public_live_transcripts'))
                            or not callable(getattr(provider,'conversation_foreground_delegate',None))
                            or not callable(getattr(provider,'conversation_live_context',None))
                            or not callable(getattr(provider,'public_live_integrator_context',None))
                            or getattr(app.state,'native_history',None) is None):
                        raise LiveUnavailable('native_reader_unavailable')
                lease=AvatarVoiceLease(app.state.voice_active,human,binding,owner['native_thread'])
                client=OpenAILive(selected['api_key_file'])
                # Validate this explicitly configured project file before mic
                # permission; never discover or reinterpret Codex credentials.
                await asyncio.to_thread(client.prepare_transport)
                from .voice_studio import configured_live_profiles,configured_local_profiles,configured_profiles,choice,apply_choice
                live_profiles=configured_live_profiles(config)
                local_fallback=getattr(app.state,'configured_local_profiles',None)
                local_profiles=configured_local_profiles(config,fallback=local_fallback)
                profiles=configured_profiles(config,local_fallback=local_fallback)
                workshop=getattr(app.state,'avatar_workshop',None)
                voice_choice=None
                voice_backup=None
                select_current_voice=match_voice and native_backend and not meta.get('renewal')
                if select_current_voice and (not live_profiles or workshop is None):
                    raise ValueError('Current Conversation voice is unavailable')
                if live_profiles and workshop is not None:
                    revision=await asyncio.to_thread(workshop.voice_for_conversation,human,profiles) if select_current_voice or meta.get('voice_start')=='new' else None
                    if revision is not None and revision['profile']['provider']=='local-command':
                        voice_choice=choice(None,live_profiles[0])
                        voice_backup={'provider':'openai-live','voice':live_profiles[0]['voice'],
                            'reason':'local_command_read_aloud_only',
                            'configured_voice':revision['profile']['voice'],
                            'message':'Live conversation uses OpenAI; Ratios is for reading replies.'}
                    else:
                        voice_choice=choice(revision,revision['profile'] if revision is not None else live_profiles[0])
                        if local_profiles:
                            voice_backup={'provider':'openai-live','voice':voice_choice['profile']['voice'],
                                'reason':'local_command_read_aloud_only',
                                'configured_voice':local_profiles[0]['voice'],
                                'message':'Live conversation uses OpenAI; Ratios is for reading replies.'}
                elif local_profiles and live_profiles:
                    voice_backup={'provider':'openai-live','voice':live_profiles[0]['voice'],
                        'reason':'local_command_read_aloud_only',
                        'configured_voice':local_profiles[0]['voice'],
                        'message':'Live conversation uses OpenAI; Ratios is for reading replies.'}
                admission=await asyncio.to_thread(history.prepare,visit,human,owner,seconds,
                    resume_spec=spec if resume=='stored_fork' else None,
                    backend_mode='native' if native_backend else 'responses',replacement=meta.get('replacement'),
                    voice_choice=voice_choice,select_current_voice=select_current_voice,voice_continuation=meta.get('voice_continuation'),
                    renewal=meta.get('renewal'),
                    conversation_delivery=await asyncio.to_thread(conversation_delivery) if select_current_voice else None)
                if voice_backup is not None and isinstance(admission.get('voice_choice'),dict):
                    voice_backup['voice']=admission['voice_choice']['profile']['voice']
                admitted=True
                startup_stage='configuration'
                delivery=admission.pop('conversation_delivery',initial_delivery if match_voice and native_backend else None)
                if delivery:
                    instructions=spec['instructions']+'\nShared Conversation pronunciation and delivery preferences:\n'+delivery
                    if len(instructions.encode())>8192:
                        raise ValueError('Voice delivery exceeds the existing instruction bound')
                    spec={**spec,'instructions':instructions}
                if 'voice_choice' in admission:spec=apply_choice(spec,admission['voice_choice'],live_profiles)
                if native_backend:
                    startup_stage='native_context'
                    await send({'type':'context_preparing','id':visit,
                        **({'replacement_accepted':meta['replacement']} if meta.get('replacement') else {}),
                        **({'voice_continuation':meta['replacement']['id']} if meta.get('replacement') and admission.get('voice_choice') else {})})
                    native_context=PublicLiveSessionContext(app.state.native_history,history,provider,human,visit,owner,context_operation)
                    async def preparing_context():await send({'type':'context_preparing','id':visit})
                    read_browser=asyncio.create_task(message(66000))
                    preparing=asyncio.create_task(native_context.prepare(spec,notice=preparing_context,recheck=recheck,
                                                                         prior_visit_context=prior_visit_context))
                    done,_=await asyncio.wait((read_browser,preparing),return_when=asyncio.FIRST_COMPLETED)
                    if read_browser in done:
                        await close_before_offer(read_browser.result())
                        return
                    spec=preparing.result();preparing=None
                    current=await asyncio.to_thread(history.read,visit,human,owner)
                    history.check_capture(current)
                    admission['remaining_seconds']=max(1,int(current['admission']['expires']-time.monotonic()))
                admission['continuous_renewal']=continuous_renewal and native_backend
                admission['source_close_reasons']=sorted(history.source_close_reasons)
                if voice_backup is not None:
                    live_voice=admission.get('voice_choice',{}).get('profile',{}).get('voice') or voice_backup['voice']
                    admission['voice_backup']={**voice_backup,'voice':live_voice}
                startup_stage='offer'
                await send({'type':'prepared','id':visit,'binding':binding,'admission':admission,
                    'mode':'public_live_native_comparison' if native_backend else 'public_live_responses_comparison',
                    'source_coverage':'sideband_before_media_answer'})
                offer=await asyncio.wait_for(read_browser if read_browser is not None else message(66000),min(seconds,300))
                read_browser=None
                if offer.get('type')=='close':
                    await close_before_offer(offer)
                    return
                if set(offer)!={'type','sdp'} or offer['type']!='offer':raise ValueError('Select one WebRTC offer')
                await recheck();await current_owner()
                startup_stage='creation'
                creating=asyncio.create_task(asyncio.to_thread(history.create,visit,human,owner,offer['sdp'],spec,client))
                from .voice_admission import hold_voice_task
                hold_voice_task(socket.scope,creating)
                call=await asyncio.shield(creating)
                await recheck();await current_owner()
                startup_stage='sideband'
                sideband=await asyncio.to_thread(client.attach,call)
                # Install trusted receive before the browser can apply the SDP
                # answer and enable media. Sideband still has no pre-attach replay.
                read_provider=asyncio.create_task(asyncio.to_thread(sideband.receive))
                await send({'type':'answer','id':visit,'session':call.session_id,'sdp':call.sdp})
                startup_stage=None
                read_browser=asyncio.create_task(message(1024))
                while True:
                    readers=(read_provider,) if read_browser is None else (read_provider,read_browser)
                    done,_=await asyncio.wait(readers,timeout=.5,return_when=asyncio.FIRST_COMPLETED)
                    await recheck();await current_owner()
                    # Consume source events first when a close races a queued
                    # delegation. A browser assertion cannot complete backend work.
                    if read_provider in done:
                        event=read_provider.result()
                        if event is not None:
                            if event['type']=='session.closed':
                                result=await asyncio.to_thread(history.observe_closed,visit,human,owner,event)
                                final=result['finalization']
                                # A trusted duration expiry can precede our planned
                                # close. Keep the same two-barrier handover; never
                                # renew content/network failures or an explicit Stop.
                                expired=(final.get('reason')=='expired'
                                    and final.get('voice_usage_confirmed') is True
                                    and native_backend and continuous_renewal
                                    and not native_failure and (not closing or renewal_requested))
                                renewal_requested=renewal_requested or expired
                                provider_closed=final.get('reason')=='close_requested' or expired
                                await send({'type':'closed','id':visit,'finalization':result['finalization'],
                                    'renewal_pending':renewal_requested and provider_closed,
                                    **({'message':'Voice ended. This native request needs review; originals and work receipts are kept.'}
                                       if native_failure else {})})
                                break
                            if await asyncio.to_thread(history.event,visit,human,owner,event):
                                if native_context is not None:native_context.observe(event)
                                if native_backend and not closing and event['type']=='session.delegation.created':
                                    # Quiet progress precedes sealing the audio and
                                    # dispatching native work. It does not authorize either.
                                    try:
                                        command=await asyncio.to_thread(history.claim_quiet_progress,
                                            visit,human,owner,event['delegation']['id'])
                                        if command is not None:
                                            await recheck();await current_owner()
                                            await asyncio.to_thread(sideband.send,command)
                                    except (OSError,ValueError,RenderError,LiveUnavailable):
                                        logging.getLogger(__name__).warning('Public voice quiet progress unconfirmed')
                                await send({'type':'provider_event','event':event})
                            if (context and not native_backend and event['type']=='response.event'
                                    and event.get('event',{}).get('type')=='response.completed'):
                                # Only completed trusted function items can select a
                                # read. Provider data never grants work execution.
                                await asyncio.to_thread(serve_context,history,visit,human,
                                    owner,provider,sideband,event.get('delegation_id'))
                        read_provider=asyncio.create_task(asyncio.to_thread(sideband.receive))
                    action=None
                    if read_browser in done:
                        try:
                            action=read_browser.result()
                        except WebSocketDisconnect:
                            if not closing:
                                raise
                            # The authenticated close already owns this bounded
                            # drain. Browser loss cannot erase a provider receipt.
                            browser_gone=True
                            read_browser=None
                    if action is not None:
                        if source_seals and action.get('type')=='source_sealed' and not closing:
                            receipt=await asyncio.to_thread(accept_seal,history,visit,human,owner,action,provider)
                            await send({'type':'source_seal_recorded','visit':visit,'seal':receipt})
                        else:
                            if action.get('type')!='close' or set(action)-{'type','reason'}:
                                raise ValueError('Select a matching source acknowledgment or an explicit close')
                            renewal_requested=action.get('reason')=='transport_renewal'
                            if 'reason' in action:
                                reason=action['reason']
                                if not isinstance(reason,str) or reason not in history.close_reasons:
                                    raise ValueError('Select a known voice close diagnostic')
                                if reason=='transport_renewal':
                                    if not (continuous_renewal and native_backend):raise ValueError('Continuous native renewal is not selected')
                                # A diagnostic is optional. Its storage failure must
                                # not prevent explicit Stop/final usage; begin_close
                                # still rechecks the current authorized owner.
                                with suppress(OSError,ValueError,RenderError):
                                    await asyncio.to_thread(history.record_close_reason,visit,human,owner,reason)
                            # Planned renewal first lets already requested raw
                            # source seals/preparation settle. Explicit Stop never
                            # waits for optional work and cancels successor admission.
                            if not renewal_requested:await begin_close()
                        read_browser=asyncio.create_task(message(1024))
                    if returning is not None and returning.done():
                        completed=returning;returning=None
                        try:completed.result()
                        except NativeReturnNeedsReview as error:
                            held_returns.add(error.source)
                            logging.getLogger(__name__).warning('An individual public voice result needs review')
                            if not closing:
                                await send({'type':'notice','code':'native_results_unavailable'})
                        except (OSError,ValueError,RenderError,ProviderUnavailable,LiveUnavailable) as error:
                            # Returning older work is optional to this live transport.
                            # Keep its exact uncertain cursor/append; do not retry it
                            # or terminate otherwise healthy current speech. Owner
                            # authorization is still rechecked by send/the main loop.
                            returns_unavailable=True
                            logging.getLogger(__name__).warning('Public voice result reading stopped: %s',type(error).__name__)
                            if not closing:await send({'type':'notice','code':'native_results_unavailable'})
                    if syncing is not None and syncing.done():
                        completed=syncing;syncing=None
                        try:completed.result()
                        except Exception as error:
                            logging.getLogger(__name__).warning('Public native context sync failed: %s',type(error).__name__)
                            native_context.sync_failed=True;native_context.stop_updates()
                            native_context.producer.status='needs_review'
                            if not closing:native_failure=True;await begin_close()
                    if preparing is not None and preparing.done():
                        completed=preparing;preparing=None
                        try:outcome=completed.result()
                        except Exception as error:
                            # A programming/adapter error must follow the same
                            # owned close protocol, not tear down the sideband
                            # before final usage can arrive. Cancellation still
                            # propagates; independent native work is preserved.
                            logging.getLogger(__name__).warning(
                                'Public native preparation failed: %s',type(error).__name__)
                            if not closing:native_failure=True;await begin_close()
                        else:
                            if outcome['state']=='unconfirmed' and not closing:
                                # The exact work intent and synchronized source
                                # context are retained. A lost delegation ACK is
                                # not a failure of current speech. Never resubmit
                                # it: its native_pipeline already fences replay.
                                await send({'type':'notice','code':'native_handoff_unconfirmed'})
                            elif outcome['state']!='admitted' and not closing:
                                native_failure=True;await begin_close()
                    if not closing:
                        value=await asyncio.to_thread(history.read,visit,human,owner)
                        try:history.check_capture(value)
                        except ValueError:
                            await begin_close()
                        else:
                            if source_seals and not any(row.get('source_seal',{}).get('state')=='requested'
                                    for row in value['delegations'].values()):
                                pending=next((key for key,row in value['delegations'].items()
                                    if row.get('target')=='client' and 'source_seal' not in row),None)
                                if pending is not None:
                                    command=await asyncio.to_thread(request_seal,history,visit,human,owner,pending,provider)
                                    if command is not None:await send(command)
                            if native_backend and preparing is None:
                                pending=next((key for key,row in value['delegations'].items()
                                    if row.get('source_seal',{}).get('state') in ('sealed','empty') and 'native_pipeline' not in row),None)
                                if pending is not None:
                                    loop=asyncio.get_running_loop()
                                    def before_delegate():
                                        return asyncio.run_coroutine_threadsafe(synchronize_context(),loop).result(timeout=35)
                                    preparing=asyncio.create_task(asyncio.to_thread(prepare_native,
                                        history,visit,human,owner,pending,provider,selected['api_key_file'],
                                        stopped=preparation_stopped,before_delegate=before_delegate))
                            if (native_context is not None and syncing is None and preparing is None
                                    and native_context.sync_due()):
                                syncing=asyncio.create_task(synchronize_context())
                            if (native_backend and not returns_unavailable and returning is None
                                    and asyncio.get_running_loop().time()>=result_poll
                                    and (prior_visit_context or observed_return_delegations(value,visit,held_returns))):
                                result_poll=asyncio.get_running_loop().time()+.5
                                returning=asyncio.create_task(asyncio.to_thread(return_next_native_part,history,visit,human,owner,
                                    result_index,provider,sideband,stopped=preparation_stopped,
                                    prior_visit_context=prior_visit_context,held_returns=frozenset(held_returns)))
                                result_index+=1
                    if renewal_requested and not closing:
                        pending_value=await asyncio.to_thread(history.read,visit,human,owner)
                        pending_sources=any(row.get('target')=='client' and (
                            row.get('source_seal',{}).get('state')=='requested'
                            or 'source_seal' not in row or 'native_pipeline' not in row)
                            for row in pending_value['delegations'].values())
                        if not pending_sources and (preparing is None or preparing.done()):await begin_close()
                    if closing:
                        command=await asyncio.to_thread(history.close_intent,visit,human,owner)
                        if command is not None:await asyncio.to_thread(sideband.send,command)
                        if asyncio.get_running_loop().time()>=close_deadline:
                            await send({'type':'finalization_unconfirmed','id':visit,'message':'Voice paused; pending work and final usage need review.'})
                            break
        except (OSError,ValueError,RenderError,LiveUnavailable,CodexVoiceUnavailable,
                ProviderUnavailable,HTTPException,TimeoutError,WebSocketDisconnect) as error:
            # Fixed classifications only: useful diagnosis without source text,
            # provider payloads, credentials or owner identifiers in logs.
            outcomes={'native_reader_unavailable','project_key_unavailable','sideband_dependency_unavailable',
                'prior_creation_needs_review','creation_storage_full','stored_continuation_needs_review',
                'sideband_unavailable','sideband_detached','sideband_closed','creation_unconfirmed'}
            outcome=error.outcome if isinstance(error,LiveUnavailable) and error.outcome in outcomes else _startup_failure_code(error)
            logging.getLogger(__name__).warning('Public voice transport ended: %s stage=%s outcome=%s',
                type(error).__name__,startup_stage or 'admission',outcome)
            failure=_startup_failure_code(error)
            if admitted and startup_stage is not None:
                with suppress(OSError,ValueError,RenderError):
                    await asyncio.to_thread(history.startup_failure,visit,human,owner,startup_stage,failure)
            messages={
                'stored_continuation_needs_review':'The previous conversation needs review before continuing. No new voice call was created.',
                'prior_creation_needs_review':'The previous voice connection is not confirmed closed. Your recordings and work are kept for review.',
                'creation_storage_full':'Voice history storage is full. Your recordings and work are kept; review storage before starting another call.',
                'native_reader_unavailable':'This native voice comparison needs its prepared server update. No voice call was opened.',
                'sideband_dependency_unavailable':'Voice needs its configured transport update. No call was opened.',
                'project_key_unavailable':'This voice comparison needs its configured OpenAI project access. Your recordings and work are unchanged.'}
            from .voice_admission import admission_failure
            message=admission_failure(error) or (messages.get(error.outcome) if isinstance(error,LiveUnavailable) else None)
            if isinstance(error,VoiceStorageFull):
                message='There’s no room to save a new recording. Your recordings are kept. Try again after storage is available.'
            if message is None and startup_stage=='native_context' and failure=='context_changed':
                message='Your conversation changed while voice was starting. Tap Reconnect voice to try again; your work is kept.'
            replacement=None
            accepted=meta.get('replacement') if admitted else None
            accepted_voice=accepted['id'] if accepted and admission.get('voice_choice') else None
            # A held app lease proves this human has no other app voice owner.
            # Offer review only; the next explicit user action authorizes a new
            # known-created, ended native transport. Unknown POSTs stay held.
            if native_backend and lease is not None and not admitted:
                with suppress(OSError,ValueError,RenderError):
                    accepted=await asyncio.to_thread(history.accepted_replacement,human,owner,meta.get('replacement'))
                    if accepted:
                        prior=await asyncio.to_thread(history.read,accepted['id'],human,owner)
                        accepted_voice=accepted['id'] if prior.get('voice_choice') else None
                with suppress(OSError,ValueError,RenderError):
                    replacement=await asyncio.to_thread(history.replacement_offer,human,owner)
                if replacement:
                    message='The previous voice connection ended without confirmed final usage. Tap Reconnect voice to open a replacement. Recordings and pending work are kept.'
                elif accepted:
                    message='Voice stopped while preparing your conversation. Tap Reconnect voice to try again; your work is kept.'
            with suppress(Exception):
                await asyncio.wait_for(socket.send_json({'type':'unconfirmed','id':visit,
                    **({'replacement':replacement} if replacement else {}),
                    **({'replacement_accepted':accepted} if accepted else {}),
                    **({'voice_continuation':accepted_voice} if accepted_voice else {}),
                    'message':message or 'Voice paused. Keep your original audio; the connection and pending work need review.'}),2)
        finally:
            with CancelScope(shield=True):
                try:
                    preparation_stopped.set()
                    if native_context is not None:native_context.stop_updates()
                    if admitted:
                        with suppress(Exception):await asyncio.to_thread(history.end_capture,visit,human,binding)
                    for task in (read_browser,read_provider):
                        if task is not None:
                            task.cancel()
                            with suppress(BaseException):await task
                    # Retain one in-flight POST's actual outcome. Never reissue a lost
                    # request or send session.close as disconnected-client cleanup.
                    pending=list({task for task in (creating,preparing,returning,syncing) if task is not None}|context_syncs)
                    if pending:
                        with suppress(BaseException):
                            await asyncio.wait_for(asyncio.shield(asyncio.gather(*pending,return_exceptions=True)),NATIVE_CONTEXT_DRAIN_SECONDS)
                    if sideband is not None:
                        with suppress(Exception):await asyncio.to_thread(sideband.detach)
                    if native_context is not None:
                        settled=(preparing is None or preparing.done()) and not context_syncs and not context_operations
                        with suppress(Exception):
                            async with asyncio.timeout(25):await native_context.close(settled=settled)
                            context_closed=settled and native_context.producer.status=='closed'
                    if admitted:
                        with suppress(Exception):await asyncio.to_thread(history.end_capture,visit,human,binding)
                    if visit:history.release_sources(visit)
                    # Final usage is not native-context readiness. Release only
                    # this settled owner, then publish the second barrier. An
                    # exception or still-running operation leaves renewal held.
                    pending=[task for task in (creating,preparing,returning,syncing,*context_operations,*context_syncs)
                             if task is not None and not task.done()]
                    if renewal_requested and provider_closed and context_closed and not pending and not context_operations and not context_syncs and not native_failure:
                        with suppress(Exception):
                            await recheck();await current_owner()
                            owner_cleanup_finished=True;release_owner_if_settled()
                            renewal=await asyncio.to_thread(history.ready_for_renewal,visit,human,owner,
                                allow_expired=True)
                            await send({'type':'successor_ready','id':visit,'renewal':renewal})
                    if pre_offer_closed:
                        # There was no provider creation. Acknowledge only after
                        # releasing the old app lease so a fresh entry can proceed.
                        owner_cleanup_finished=True
                        if release_owner_if_settled():
                            with suppress(Exception):await send({'type':'startup_ended','id':visit})
                    with suppress(Exception):await asyncio.wait_for(socket.close(),1)
                finally:
                    if lease is not None:
                        owner_cleanup_finished=True
                        pending=[task for task in (creating,preparing,returning,syncing,*context_operations,*context_syncs)
                                 if task is not None and not task.done()]
                        for task in pending:task.add_done_callback(release_owner_if_settled)
                        release_owner_if_settled()
    return True
