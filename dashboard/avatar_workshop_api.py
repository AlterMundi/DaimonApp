"""Existing App authentication and CSRF for account-owned workshop revisions."""
import asyncio
import hashlib
import json
import secrets
from pathlib import Path

from fastapi import HTTPException,Request
from fastapi.responses import FileResponse,Response,RedirectResponse

from .avatar_workshop import AvatarWorkshop,WorkshopConflict
from .provider import ProviderUnavailable
from scripts.speech_render import RenderError


def install(app,config,provider,authorize,origins,mission_host=None):
    store=AvatarWorkshop(config['state_dir'])
    app.state.avatar_workshop=store
    # Only the shipped MIT editor/modules are public. Account revisions never
    # enter this tree, and request paths cannot select arbitrary local files.
    public=(Path(__file__).parent/'web/avatar-workshop').resolve()
    release_root=Path(config['state_dir']).resolve()/'shared-app-assets/avatar-workshop'
    from . import shared_asset_release as releases
    font_assets={'experiments/school-avatar-quest/archive-assets/pixelifysans.ttf',
                 'experiments/school-avatar-quest/archive-assets/nunito.ttf'}
    assets={p.relative_to(public).as_posix():p for p in public.rglob('*')
            if p.is_file() and not p.is_symlink() and (p.suffix in ('.mjs','.css','.html','.json') or p.relative_to(public).as_posix() in font_assets)
            and p.name!='PROVENANCE.json' and p.name!='validate-design.mjs'}

    @app.get('/assets/avatar-workshop/{name:path}')
    async def workshop_asset(name:str,request:Request):
        try:
            if name.startswith('releases/'):
                parts=name.split('/',2)
                if len(parts)!=3:raise FileNotFoundError(name)
                _,release,path=parts
                raw,sha=releases.asset(release_root,release,path,public)
                media='text/javascript' if path.endswith('.mjs') else 'font/ttf' if path.endswith('.ttf') else None
                if media is None:
                    import mimetypes
                    media=mimetypes.guess_type(path)[0] or 'application/octet-stream'
                return Response(raw,media_type=media,headers={'ETag':'"'+sha+'"','Cache-Control':'public, max-age=31536000, immutable'})
            selected=releases.current(release_root)
            if selected:
                releases.manifest(release_root,selected['release'],public)
                if not releases.safe_name(name):raise FileNotFoundError(name)
                # Pin the entire module/font graph before an editor opens. An
                # update never reloads an active editor or changes its draft.
                target='../'*(len(name.split('/'))-1)+'releases/'+selected['release']+'/'+name
                if request.url.query:target+='?'+request.url.query
                return RedirectResponse(target,status_code=307,headers={'Cache-Control':'no-store'})
            if name not in assets:raise FileNotFoundError(name)
            media='text/javascript' if name.endswith('.mjs') else 'font/ttf' if name.endswith('.ttf') else None
            return FileResponse(assets[name],media_type=media,headers={'Cache-Control':'public, max-age=0, must-revalidate'})
        except (FileNotFoundError,KeyError):raise HTTPException(404,'Workshop asset unavailable') from None
        except (OSError,ValueError,TypeError):raise HTTPException(503,'Workshop release unavailable; saved avatars are kept') from None

    async def owner(request,write=False):
        session=await authorize(request)
        if dict(session).get('scope','interaction_only')!='interaction_only':
            raise HTTPException(403,'The avatar workshop requires your own interaction access')
        human=session['human']
        if not provider.authorized(human):raise HTTPException(403,'Avatar account access changed')
        if write and (request.headers.get('origin') not in origins or not secrets.compare_digest(
                request.headers.get('x-dashboard-csrf',''),session['csrf'])):
            raise HTTPException(403,'Fresh avatar action token required')
        return human

    async def call(request,function,*args,write=False):
        human=await owner(request,write)
        try:value=await asyncio.to_thread(function,human,*args)
        except WorkshopConflict as e:raise HTTPException(409,str(e)) from None
        except KeyError:raise HTTPException(404,'Avatar revision unavailable for this account') from None
        except (ValueError,TypeError) as e:raise HTTPException(400,str(e)) from None
        except (OSError,RenderError,ProviderUnavailable):
            raise HTTPException(503,'Avatar storage unavailable; previous selection is kept') from None
        # A committed write is retained even if access expires before its ACK.
        await owner(request,write)
        return value

    @app.get('/api/interaction/avatars')
    async def avatars(request:Request):
        return await call(request,store.snapshot)

    @app.get('/api/interaction/avatars/voice')
    async def voices(request:Request):
        from .voice_studio import configured_profiles,LIVE_MODELS
        value=await call(request,store.voice_snapshot)
        profiles=configured_profiles(config, local_fallback=getattr(app.state, 'configured_local_profiles', None))
        return {**value,'profiles':profiles,'profile_source':'receiving_configuration','compatible_models':list(LIVE_MODELS),
                'audition_available':previews.available(await owner(request)),'selection_scope':'next_logical_conversation',
                'message':None if profiles else 'OpenAI voice is not configured for this account.'}

    @app.post('/api/interaction/avatars/voice')
    async def change_voice(request:Request):
        from .voice_studio import configured_profiles
        await owner(request,True)
        raw=bytearray()
        async for chunk in request.stream():
            raw.extend(chunk)
            if len(raw)>8192:raise HTTPException(413,'Voice revision exceeds 8KiB')
        try:body=json.loads(raw)
        except ValueError:raise HTTPException(400,'Select one voice action') from None
        if not isinstance(body,dict):raise HTTPException(400,'Select one voice action')
        profiles=configured_profiles(config, local_fallback=getattr(app.state, 'configured_local_profiles', None))
        if body.get('action')=='save' and set(body) in ({'action','id','profile','delivery','parentId','generation'},
                                                     {'action','id','profile','delivery','parentId','generation','name'}):
            if body['profile'] not in profiles:raise HTTPException(400,'Voice is not configured for this service')
            return await call(request,store.voice_save,body['id'],body['profile'],body['delivery'],body['parentId'],body['generation'],
                              *([body['name']] if 'name' in body else []),write=True)
        if body.get('action')=='use' and set(body)=={'action','id','generation'}:
            return await call(request,store.voice_select,body['id'],body['generation'],profiles,write=True)
        raise HTTPException(400,'Select Save revision or Use on next conversation')

    @app.get('/api/interaction/avatars/{ident}')
    async def avatar(request:Request,ident:str,format:str='record'):
        if format not in ('record','canonical'):
            await owner(request)
            raise HTTPException(400,'Select record or canonical format')
        value=await call(request,store.get,ident,format=='canonical')
        if format=='record':return value
        # Preserve the stored validator bytes, including Unicode and key order.
        # call() rechecks current account access after the immutable read.
        raw=value.encode('utf-8')
        return Response(raw,media_type='application/json',headers={
            'Cache-Control':'private, no-store','ETag':'"sha256-'+hashlib.sha256(raw).hexdigest()+'"',
            'Content-Disposition':'attachment; filename="'+ident+'.avatar.json"',
            'X-Content-Type-Options':'nosniff'})

    def mission():
        if mission_host is None:
            raise HTTPException(503,'The school mission host is not connected')
        from .avatar_mission import AvatarMission
        return AvatarMission(store,mission_host)

    @app.get('/api/interaction/avatars/missions/{request_id}')
    async def mission_entry(request:Request,request_id:str):
        await owner(request)
        return await call(request,mission().entry,request_id)

    @app.post('/api/interaction/avatars/missions/{request_id}')
    async def mission_return(request:Request,request_id:str):
        await owner(request,True)
        raw=bytearray()
        async for chunk in request.stream():
            raw.extend(chunk)
            if len(raw)>256:raise HTTPException(413,'Select one saved revision')
        try:body=json.loads(raw)
        except ValueError:raise HTTPException(400,'Select one saved revision') from None
        if not isinstance(body,dict) or set(body)!={'revision_id'}:
            raise HTTPException(400,'Select one saved revision')
        return await call(request,mission().return_saved,request_id,body['revision_id'],write=True)

    @app.post('/api/interaction/avatars')
    async def change_avatar(request:Request):
        await owner(request,True)
        raw=bytearray()
        async for chunk in request.stream():
            raw.extend(chunk)
            if len(raw)>1024*1024:raise HTTPException(413,'Avatar import exceeds 1MiB')
        try:body=json.loads(raw)
        except ValueError:raise HTTPException(400,'Select one avatar action') from None
        if not isinstance(body,dict):raise HTTPException(400,'Select one avatar action')
        if body.get('action')=='save' and set(body)=={'action','id','design','parentId','generation'}:
            return await call(request,store.save,body['id'],body['design'],body['parentId'],body['generation'],write=True)
        if body.get('action') in ('edit','activate') and set(body)=={'action','id','generation'}:
            def select(human,ident,generation):
                return store.select(human,ident,generation,activate=body['action']=='activate')
            return await call(request,select,body['id'],body['generation'],write=True)
        raise HTTPException(400,'Select a bounded save, edit or use action')

    from .voice_studio_preview_api import install as install_previews
    previews=install_previews(app,config,provider,store,owner,call)
    return store
