"""Private Telegram Mini App shell and explicit receiving-owner controls."""
import asyncio
from contextlib import aclosing, asynccontextmanager, contextmanager
from datetime import datetime, timezone
import hashlib
import html
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import sqlite3
import stat
import time
import tomllib
from urllib.parse import parse_qsl, urlparse, urlencode

from fastapi import FastAPI, HTTPException, Query, Request
from fastapi.responses import FileResponse, JSONResponse, HTMLResponse, Response, StreamingResponse, RedirectResponse
from init_data_py import errors, validate_by_signature

from .provider import (OwnerControlReplyUnavailable, Provider, ProviderUnavailable,
                       SubmissionRefused)
from .computer_health import ComputerHealth, HealthUnavailable
from .coordination import Coordination, CoordinationUnavailable, ControlRejected
from .visual import VisualSelectionInvalid
from .alerts import Receiver as AlertsReceiver, AlertsUnavailable
from .traffic import Traffic
from .menu_attention import attention_projection
from .operator import sessions_selection
from .speech import Speech, SpeechUnavailable, speech_part
from .media_retention import MediaRetention, RetentionUnavailable
from .companion import Grants as CompanionGrants, permitted as companion_permitted, application_identity
from .home_auth import HomeAuth
from scripts.speech_render import RenderError


def validate_launch(raw, bot_id):
    # Reuse Nexus's inspected production Ed25519 pattern; a menu launch has no start_param.
    try:
        pairs = parse_qsl(raw, keep_blank_values=True, strict_parsing=True,
                          encoding='utf-8', errors='strict', max_num_fields=40)
        if len({key for key, _ in pairs}) != len(pairs):
            raise ValueError('Duplicate field')
        data = validate_by_signature(raw, bot_id, environment='prod', expires_in=300)
        if data.issued_at.timestamp() > datetime.now(timezone.utc).timestamp() + 30:
            raise ValueError('Future launch')
        if not data.user or data.user.id <= 0:
            raise ValueError('No signed user')
        return data.user.id
    except (errors.InvalidInitDataError, ValueError, UnicodeError, TypeError) as exc:
        raise ValueError('Invalid or expired Telegram launch') from exc


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()


def create_app(config=None, provider=None, validator=validate_launch, alerts=None, traffic=None, coordination_control=None):
    if config is None:
        config = tomllib.loads(Path(os.environ['TELECODEX_DASHBOARD_CONFIG']).read_text())
    provider = provider or Provider(config)
    application = application_identity(config, provider)
    telegram_launch = 'application_id' not in config
    companions = CompanionGrants(config, provider)
    home_auth = companions.home = HomeAuth(config, provider)
    only_openai = config.get('voice_services_only') == 'openai'
    if config.get('voice_services_only') not in (None, 'openai') or only_openai and config.get('voice_services_default') != 'openai':
        raise ValueError('Select a coherent OpenAI-only voice configuration')
    from scripts.speech_render import PCM_PROVIDERS, route
    # One-sentence reading default rule:
    # Reading uses speech_default when set (local requires a readable local-command
    # route in [speech] and fails closed at startup; openai uses [speech_openai];
    # current uses [speech]); when omitted, voice_services_only="openai" retires
    # legacy [speech] (refusing startup if [speech] holds a local-command route
    # without speech_default="local"), and otherwise a readable [speech] binding is
    # required (failing closed if unreadable/missing) where local-command always
    # wins over voice_services_default="openai".
    speech_default = config.get('speech_default')
    if speech_default not in (None, 'local', 'current', 'openai'):
        raise ValueError('Select a supported default speech route')
    if only_openai and speech_default == 'current':
        raise ValueError('Legacy current speech is retired under voice_services_only="openai"; select local or openai')
    local_speech = None
    has_local_command = False
    startup_local_profiles = []
    if config.get('speech'):
        if speech_default == 'local':
            local_speech = Speech(config['speech'])
            try:
                local_route = route(local_speech.binding)
            except (OSError, ValueError, RenderError):
                raise ValueError('Default local speech binding is unreadable or invalid; no fallback') from None
            if local_route['provider'] != 'local-command':
                raise ValueError('Default local speech requires a local-command route')
            if local_speech.streaming:
                raise ValueError('Local command speech cannot declare streaming_output')
            if not local_speech.incremental:
                raise ValueError('Local command speech requires incremental_segments=true')
            local_speech.provider = 'local-command'
            has_local_command = True
            startup_local_profiles = [{'provider': 'local-command', 'api': 'read-aloud',
                                       'model': local_route['model'], 'voice': local_route['voice']}]
        elif not only_openai:
            local_speech = Speech(config['speech'])
            try:
                candidate_route = route(local_speech.binding)
            except (OSError, ValueError, RenderError):
                raise ValueError('Configured speech binding is unreadable or invalid; no fallback') from None
            if candidate_route['provider'] == 'local-command':
                if local_speech.streaming:
                    raise ValueError('Local command speech cannot declare streaming_output')
                if not local_speech.incremental:
                    raise ValueError('Local command speech requires incremental_segments=true')
                local_speech.provider = 'local-command'
                has_local_command = True
                startup_local_profiles = [{'provider': 'local-command', 'api': 'read-aloud',
                                           'model': candidate_route['model'], 'voice': candidate_route['voice']}]
        elif speech_default is None:
            # Under voice_services_only="openai" without speech_default, [speech] is retired.
            # Refuse startup if [speech] actually points to a local-command route so an
            # intended local route is never silently bypassed or flipped to OpenAI on restart.
            candidate = Speech(config['speech'])
            try:
                candidate_route = route(candidate.binding)
            except (OSError, ValueError, RenderError):
                candidate_route = None
            if candidate_route is not None and candidate_route['provider'] == 'local-command':
                raise ValueError('Set speech_default="local" to enable a local-command route under voice_services_only="openai"')
    elif speech_default == 'local':
        raise ValueError('Configured default local speech unavailable; no fallback')
    speech = local_speech if local_speech is not None else (Speech(config['speech_openai']) if only_openai and config.get('speech_openai') else None)
    if speech:
        speech.media_retention = MediaRetention(config['media_retention']) if config.get('media_retention') else None
    openai_speech = Speech(config['speech_openai']) if config.get('speech_openai') else None
    if openai_speech:
        if not speech or route(openai_speech.binding)['provider'] != 'openai-realtime' or openai_speech.word_timestamps:
            raise ValueError('Explicit OpenAI speech requires its own bounded Realtime route')
        openai_speech.provider = 'openai-realtime'
        openai_speech.capacity = speech.capacity
        openai_speech.media_retention = speech.media_retention
        if only_openai and not has_local_command:
            speech.provider = 'openai-realtime'
    services_default = config.get('voice_services_default','current')
    if services_default not in ('current','openai') or services_default=='openai' and openai_speech is None:
        raise ValueError('Configured default voice services unavailable; no fallback')
    if speech_default == 'local':
        default_speech = speech
        default_speech_profile = 'local'
    elif speech_default == 'openai':
        if openai_speech is None:
            raise ValueError('Configured default OpenAI speech unavailable; no fallback')
        default_speech = openai_speech
        default_speech_profile = 'openai'
    elif speech_default == 'current':
        if speech is None:
            raise ValueError('Configured default speech unavailable; no fallback')
        default_speech = speech
        default_speech_profile = 'local' if has_local_command else 'current'
    elif has_local_command:
        # A configured local-command route always wins over voice_services_default="openai"
        # so ASR/Live defaults never redirect read-aloud to paid OpenAI.
        default_speech = speech
        default_speech_profile = 'local'
    else:
        default_speech = openai_speech if services_default == 'openai' else speech
        default_speech_profile = 'openai' if services_default == 'openai' else 'current'
    default_speech_provider = None
    if default_speech is not None:
        if default_speech.provider:
            default_speech_provider = default_speech.provider
        else:
            try:
                default_speech_provider = route(default_speech.binding)['provider']
            except (OSError, ValueError, RenderError):
                default_speech_provider = None
    origin = config['origin']
    prefix = config.get('prefix', '/sessions')
    additional_origins = config.get('additional_origins', [])
    if not isinstance(additional_origins, list) or len(additional_origins) > 8:
        raise ValueError('Bounded exact additional origins required')
    for candidate in additional_origins:
        if not isinstance(candidate, str) or any(c.isspace() or c in "\\\"'<>" for c in candidate):
            raise ValueError('Exact HTTPS additional origin required')
        parsed = urlparse(candidate)
        try:
            parsed.port
        except ValueError:
            raise ValueError('Exact HTTPS additional origin required') from None
        if parsed.scheme != 'https' or not parsed.hostname or parsed.path or parsed.query or parsed.fragment or parsed.username or parsed.password:
            raise ValueError('Exact HTTPS additional origin required')

    launcher_origins = config.get('alerts', {}).get('launcher_origins', [])
    if not isinstance(launcher_origins, list) or len(launcher_origins) > 8:
        raise ValueError('Bounded exact launcher origins required')
    for candidate in launcher_origins:
        parsed = urlparse(candidate)
        if parsed.scheme != 'https' or not parsed.hostname or parsed.path or parsed.query or parsed.fragment or parsed.username or parsed.password:
            raise ValueError('Exact HTTPS launcher origin required')
    daimon_name = config.get('daimon_name', 'Daimon')
    if not isinstance(daimon_name, str) or not 1 <= len(daimon_name) <= 80 or any(ord(c) < 32 for c in daimon_name):
        raise ValueError('daimon_name must be a display name of 1 to 80 characters')
    conversation_legacy_avatar = config.get('conversation_legacy_avatar', False)
    if not isinstance(conversation_legacy_avatar, bool):
        raise ValueError('conversation_legacy_avatar must be a boolean')
    conversation_appearance = config.get('conversation_appearance', 'inherit')
    if conversation_appearance not in ('inherit', 'authored'):
        raise ValueError('conversation_appearance must be inherit or authored')
    appearance = config.get('appearance_origin', '').rstrip('/')
    if appearance:
        u = urlparse(appearance)
        if (u.scheme != 'https' or not u.netloc or u.path or u.query or u.fragment or
                u.username or u.password or any(c.isspace() or c in "\\\"'<>" for c in appearance)):
            raise ValueError('Exact public Homemaker consumer origin required')
    if (urlparse(origin).scheme != 'https' or urlparse(origin).netloc == ''
            or urlparse(origin).path not in ('', '/') or not re.fullmatch(r'/[a-zA-Z0-9_-]+', prefix)):
        raise ValueError('Exact HTTPS origin and one-segment prefix required')
    state = Path(config['state_dir'])
    state.mkdir(mode=0o700, parents=True, exist_ok=True)
    info = state.lstat()
    if not state.is_dir() or state.is_symlink() or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError('Dashboard state must be owner-only')
    computer_health = ComputerHealth(config)
    coordination = Coordination(config, provider)
    db_path = state / 'dashboard.sqlite3'
    if db_path.exists() or db_path.is_symlink():
        info = db_path.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise ValueError('Unsafe dashboard state file')
    if alerts is None and config.get('alerts', {}).get('enabled') is True:
        alerts = AlertsReceiver(config, provider)
    if traffic is None and config.get('traffic', {}).get('enabled') is True:
        traffic = Traffic(config, provider)
    if traffic is not None and alerts is not None:
        alerts.dispatch_ready = traffic.notification_ready
    scope_binding = [application,
        getattr(provider, 'binding_bytes', getattr(provider, 'receiver_bytes', b'')).hex()]
    if alerts is not None:
        scope_binding.append(alerts.binding)
    binding = digest(json.dumps(scope_binding))

    @contextmanager
    def database():
        conn = sqlite3.connect(db_path, timeout=3)
        conn.row_factory = sqlite3.Row
        try:
            with conn:
                yield conn
        finally:
            conn.close()

    with database() as db:
        db.executescript('''CREATE TABLE IF NOT EXISTS sessions(token_hash TEXT PRIMARY KEY,
            human INTEGER NOT NULL,expires INTEGER NOT NULL,csrf TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS actions(human INTEGER,nonce TEXT,state TEXT,result TEXT,
            PRIMARY KEY(human,nonce));
            CREATE TABLE IF NOT EXISTS conversation_drafts(human INTEGER NOT NULL, binding TEXT NOT NULL,
            revision INTEGER NOT NULL, text TEXT NOT NULL, updated INTEGER NOT NULL,
            PRIMARY KEY(human,binding));''')
    db_path.chmod(0o600)

    @asynccontextmanager
    async def lifespan(app):
        if traffic is not None:
            traffic.start()
        if alerts is not None:
            alerts.start()
        yield
        if alerts is not None:
            alerts.close()
        if traffic is not None:
            traffic.close()
        computer_health.close()
        provider.close()

    app = FastAPI(lifespan=lifespan, docs_url=None, redoc_url=None, openapi_url=None)
    app.state.configured_local_profiles = startup_local_profiles

    @app.middleware('http')
    async def boundaries(request, call_next):
        # A device credential never acquires the ambient Telegram session or
        # administrative routes, even when a browser also carries a valid cookie.
        if any(value.lower().startswith('companion') for value in request.headers.getlist('authorization')):
            try:
                await authorize_async(request)
            except HTTPException as exc:
                return JSONResponse({'detail':exc.detail}, status_code=exc.status_code)
        if request.method == 'POST':
            request.state.came = time.monotonic()  # given_ago adds what the body takes
            allowed = launcher_origins if request.url.path == '/api/alerts/attention' else [origin, *additional_origins]
            # A worker's scoped Home publisher call is not a browser request: it
            # carries only its per-topic credential and no ambient session.
            from .gateway_client import home_publisher_request
            if request.headers.get('origin') not in allowed and not home_publisher_request(request):
                return JSONResponse({'detail': 'Wrong request origin'}, status_code=403)
            # Bound chunked bodies as well as Content-Length before parsing them.
            if request.url.path in ('/api/interaction/voice','/api/interaction/voice/limited','/api/interaction/voice/openai','/api/interaction/voice/openai/limited','/api/interaction/voice/previous','/api/interaction/voice/previous/limited','/api/interaction/voice/openai-live','/api/interaction/voice/openai-live/limited','/api/interaction/voice/openai-live/interrupt','/api/interaction/voice/previous-live','/api/interaction/voice/previous-live/limited','/api/interaction/voice/recover','/api/interaction/visual','/api/interaction/files','/api/gateway/v1/voice','/api/gateway/v1/files'):
                try:
                    selected = await authorize_async(request)
                    if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), selected['csrf']):
                        raise HTTPException(403, 'Action token missing')
                except HTTPException as exc:
                    return JSONResponse({'detail':exc.detail}, status_code=exc.status_code)
                bound = 2*1024*1024 if request.url.path.endswith('/visual') else 20*1024*1024
            else:
                bound = (1048576 if request.url.path=='/api/interaction/avatars' else
                    262144 if (request.url.path in ('/api/interaction/inputs','/api/interaction/draft','/api/gateway/v1/originals') or re.fullmatch(r'/api/(?:interaction/(?:internal/)?|gateway/v1/)requests/[a-f0-9]{32}',request.url.path)) else 16384)
            # Native capture-only uploads own their fresh-auth/CSRF checks,
            # two upload slots and bounded streaming body. Do not
            # buffer them before that admission in the general JSON middleware.
            if not re.fullmatch(r'/api/interaction/voice/(?:codex|gpt-live)/visits/[a-f0-9-]{36}/recordings/(?:[0-9]|[12][0-9]|3[01])',request.url.path):
                data = bytearray()
                async for chunk in request.stream():
                    data.extend(chunk)
                    if len(data) > bound:
                        return JSONResponse({'detail': 'Request too large'}, status_code=413)
                request._body = bytes(data)
        response = await call_next(request)
        response.headers.setdefault('Cache-Control', 'no-store')
        response.headers['X-Content-Type-Options'] = 'nosniff'
        response.headers['Referrer-Policy'] = 'no-referrer'
        response.headers['X-Robots-Tag'] = 'noindex, nofollow'
        response.headers['Content-Security-Policy'] = (
            "default-src 'self'; script-src 'self' https://telegram.org" +
            (' '+appearance+'/home-style.js' if appearance else '') +
            "; style-src 'self'" + (' '+appearance if appearance else '') +
            "; font-src 'self'" + (' '+appearance if appearance else '') +
            "; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self'; base-uri 'none'; form-action 'none'; "
            "frame-ancestors 'self' https://web.telegram.org")
        try: surface = surface_selection(request,config,home_auth.enabled) if request.url.path=='/' else None
        except ValueError: surface = None
        if surface:
            response.headers['Content-Security-Policy'] += ' '+surface['parent']
            response.headers['Permissions-Policy'] = 'microphone=(self)'
        return response

    def authorize(request):
        check_binding()
        token = request.cookies.get('telecodex_dashboard', '')
        headers = request.headers.getlist('authorization')
        if headers:
            if len(headers) == 1 and (device := re.fullmatch(r'Companion ([A-Za-z0-9_-]{43})', headers[0], re.IGNORECASE)):
                grant = companions.authenticate(device.group(1))
                if grant is None:
                    raise HTTPException(401, 'Companion access is unavailable; operator enrollment required')
                own = grant.get('kind') == 'app'  # An app of the person: it speaks as them.
                if not companion_permitted(request.method, request.url.path, grant['scope'], grant.get('artifact_access', False),
                        alerts_access=own and grant['alerts_access'], native_decision_access=own and grant['native_decision_access'],
                        coordination_access=grant.get('coordination_access', False), coordination_control_access=grant.get('coordination_control_access', False), workspace_access=grant.get('workspace_access', False)):
                    raise HTTPException(403, 'Companion access is limited to the integrating conversation')
                return grant if own else {**grant, 'native_decision_access': False, '_companion_credential': True}
            # A restricted WebView may omit cookies. Never downgrade an invalid
            # explicit credential to a different ambient cookie session.
            if len(headers) != 1 or not (match := re.fullmatch(
                    r'Bearer ([A-Za-z0-9_-]{43})', headers[0], re.IGNORECASE)):
                raise HTTPException(401, 'Invalid dashboard session credential')
            token = match.group(1)
        if not headers and not token and home_auth.enabled:
            try:
                shared = home_auth.authenticate(request)
            except PermissionError as exc:
                raise HTTPException(403, str(exc)) from None
            except (ValueError, KeyError, TypeError):
                raise HTTPException(401, 'Sign in to your conversation') from None
            except (OSError, http.client.HTTPException):
                raise HTTPException(503, 'Shared authentication unavailable; retry shortly') from None
            if shared is not None:
                return shared
        with database() as db:
            session = db.execute('SELECT * FROM sessions WHERE token_hash=? AND expires>?',
                                 (digest(token + binding), time.time())).fetchone()
        if not session or not provider.authorized(session['human']):
            raise HTTPException(401, 'Open the dashboard from this bot in Telegram')
        return session

    def check_binding():
        if hasattr(provider, 'assert_binding'):
            try:
                provider.assert_binding()
            except (ProviderUnavailable, OSError):
                raise HTTPException(503, 'Receiving control binding changed; operator must requalify Sessions') from None
        if alerts is not None:
            try:
                alerts.assert_binding()
            except (AlertsUnavailable, ProviderUnavailable, OSError):
                raise HTTPException(503, 'Alerts receiving binding changed; operator must requalify Sessions') from None

    async def authorize_async(request):
        if (home_auth.enabled and not request.headers.getlist('authorization')
                and not request.cookies.get('telecodex_dashboard')
                and request.headers.get('host') == home_auth.host
                and request.cookies.get('__Host-home')):
            from starlette.concurrency import run_in_threadpool
            return await run_in_threadpool(authorize, request)
        return authorize(request)

    from .voice_admission import VoiceAdmission, VoiceAdmissionMiddleware
    app.state.voice_admission=VoiceAdmission(config['state_dir'])
    app.add_middleware(VoiceAdmissionMiddleware,admission=app.state.voice_admission)
    app.state.voice_active=set()
    from .native_history import NativeHistory
    app.state.native_history=NativeHistory(database,binding)
    from .live_transcription import install as install_live_transcription
    can_stream_transcribe = install_live_transcription(app,config,provider,authorize_async,[origin,*additional_origins])
    can_openai_stream_transcribe = install_live_transcription(app,config,provider,authorize_async,[origin,*additional_origins],configuration='streaming_transcription_openai')
    from .codex_voice_api import install as install_codex_voice
    can_codex_voice=install_codex_voice(app,config,provider,authorize_async,[origin,*additional_origins])
    from .openai_live_api import install as install_openai_live
    can_public_live=install_openai_live(app,config,provider,authorize_async,[origin,*additional_origins])
    native_avatar_default=config.get('openai_live',{}).get('default_native',False)
    if (type(native_avatar_default)is not bool or native_avatar_default and
            (not can_public_live or not (config.get('openai_live',{}).get('native_backend_enabled')is True
                or config.get('openai_live',{}).get('backend_mode')=='native'))):
        raise ValueError('Configured native Avatar default is unavailable')

    app.state.voice_preview_capacity=openai_speech.capacity if openai_speech else None
    from .avatar_workshop_api import install as install_avatar_workshop
    from .school_mission_host import compose as compose_school_mission
    install_avatar_workshop(app,config,provider,authorize_async,[origin,*additional_origins],
                            mission_host=compose_school_mission(config,provider))

    from .conversation_surface import parent_origins as surface_parents, selection as surface_selection
    surface_parents(config)
    public = Path(__file__).parent / 'web'

    @app.get('/')
    def shell(request: Request):
        if computer_health.enabled and (request.query_params.get('view') == 'health'
                or computer_health.default_view and not request.query_params.get('view')):
            computer_health.assert_binding()
            return HTMLResponse(computer_health.shell)
        try: surface = surface_selection(request,config,home_auth.enabled)
        except ValueError: raise HTTPException(400,'Conversation surface unavailable') from None
        body = (public / 'index.html').read_text()
        if surface:
            body = body.replace('<html lang="en"', '<html lang="en" data-surface-parent="'+html.escape(surface['parent'],quote=True)+'" data-surface-visit="'+surface['visit']+'"',1)
        body = body.replace('id="conversation-daimon">Daimon</span>', 'id="conversation-daimon">' + html.escape(daimon_name) + '</span>')
        shared_entry = home_auth.enabled and (request.query_params.get('view') == 'conversation'
            or request.headers.get('x-forwarded-prefix') == home_auth.entry.rstrip('/'))
        if shared_entry and (request.headers.get('host') != home_auth.host
                or request.query_params.get('view') != 'conversation'
                or request.query_params.get('client') != 'standalone'):
            query = {**dict(request.query_params), 'view': 'conversation', 'client': 'standalone'}
            return RedirectResponse(home_auth.origin + home_auth.entry + '?' + urlencode(query), status_code=307)
        if request.query_params.get('view') == 'conversation' and request.query_params.get('client') == 'standalone':
            if home_auth.enabled:
                if request.headers.get('host') != home_auth.host:
                    return RedirectResponse(home_auth.origin + home_auth.entry + '?view=conversation&client=standalone', status_code=307)
                body = body.replace('<html lang="en"', '<html lang="en" data-shared-auth="true"',1)
                body = body.replace('    <script src="assets/app.js" defer></script>',
                    '    <script src="/access-client.js" defer></script>\n    <script src="assets/app.js" defer></script>')
            body = body.replace('    <script src="https://telegram.org/js/telegram-web-app.js" defer></script>\n', '')
        from .client_build import fingerprint, stamp, workshop_assets
        assets = []
        for name in ('app.js', 'live.js', 'requests.js', 'gateway-client.js', 'interface-appearance.js', 'voice-stream.js', 'voice-session.js', 'native-conversation.js', 'codex-conversation.js', 'openai-live.js', 'live-usage.js', 'webrtc-native-audio.js', 'voice-output-pcm.js', 'microphone.js', 'visual.js', 'files.js', 'routing_graph.js', 'companion.js', 'avatar-workshop.js', 'voice-studio.js', 'sonic.js', 'pcm-speech.js', 'speech-stream.js', 'live-speech.js', 'markdown-it.min.js', 'markdown.js', 'conversation.js', 'conversation-surface.js', 'conversation-header.js', 'reply-listen.js', 'integrator-stream.js', 'session-workspace.js', 'heartbeat.js', 'timing.js', 'attention.js', 'voice-mode.js', 'style.css'):
            asset = (public / name).read_bytes()
            assets.append((name, asset))
            version = hashlib.sha256(asset).hexdigest()[:16]
            body = body.replace('assets/'+name+'"', 'assets/'+name+'?v='+version+'"')
        release, workshop = workshop_assets(public, config['state_dir'])
        assets.extend(workshop)
        body = stamp(body, fingerprint((public / 'index.html').read_bytes(), assets))
        if release:
            body = body.replace('<html lang="en"', '<html lang="en" data-workshop-release="'+release+'"', 1)
        standalone_entry = (request.query_params.get('view') == 'conversation'
                            and request.query_params.get('client') == 'standalone')
        if standalone_entry:
            body = body.replace('<title>Sessions · Telecodex</title>', '<title>Daimon Interaction</title>')
            # Select the initial visible shell before scripts or account reads.
            # This is presentation only: controls retain their existing grants.
            body = body.replace('<body>', '<body class="conversation-mode standalone-conversation">', 1)
            body = body.replace('<h1>Sessions</h1>', '<h1>Daimon</h1>', 1)
            body = body.replace('Connecting to Telegram…', 'Opening your conversation…', 1)
            body = body.replace('<section id="conversation" hidden', '<section id="conversation"', 1)
            body = body.replace('</head>', '<link rel="manifest" href="manifest.webmanifest">'
                '<meta name="theme-color" content="#0b1018">'
                '<link rel="apple-touch-icon" href="assets/interaction-192.png"></head>')
        if standalone_entry and conversation_legacy_avatar:
            body = body.replace('<html lang="en"', '<html lang="en" data-conversation-legacy-avatar="true"', 1)
        if standalone_entry and conversation_appearance == 'authored':
            body = body.replace('<html lang="en"', '<html lang="en" data-style-policy="authored"', 1)
        if appearance and not (standalone_entry and conversation_appearance == 'authored'):
            base = html.escape(appearance, quote=True)
            body = body.replace('<html lang="en"', '<html lang="en" data-style-policy="inherit"', 1)
            body = body.replace('</head>', '<link rel="stylesheet" data-home-style href="'+base+
                '/style.css?surface=sessions"><script src="'+base+'/home-style.js" defer></script></head>')
        if surface:
            body = body.replace('class="conversation-mode standalone-conversation"', 'class="conversation-mode standalone-conversation conversation-surface"',1)
        return HTMLResponse(body)

    @app.get('/manifest.webmanifest')
    def interaction_manifest():
        entry = home_auth.entry if home_auth.enabled else prefix + '/'
        return JSONResponse({'id': entry, 'name': 'Daimon Interaction', 'short_name': 'Daimon',
            'start_url': entry + '?view=conversation&client=standalone', 'scope': entry,
            'display': 'standalone', 'background_color': '#0b1018', 'theme_color': '#0b1018',
            'icons': [{'src':entry + 'assets/interaction-' + str(size) + '.png',
                       'sizes':str(size)+'x'+str(size), 'type':'image/png', 'purpose':'any'}
                      for size in (192,512)]}, media_type='application/manifest+json')

    @app.get('/api/interaction/foreground')
    async def foreground_history(request:Request,before:int=0):
        session=await authorize_async(request)
        if not 0<=before<=2**63-1:raise HTTPException(400,'Invalid foreground history cursor')
        value=await asyncio.to_thread(app.state.native_history.page,session['human'],before)
        await authorize_async(request)
        return value

    @app.get('/api/interaction/events')
    @app.get('/api/gateway/v1/changes')
    async def interaction_events(request: Request):
        session = await authorize_async(request)
        from starlette.concurrency import run_in_threadpool
        from .live import changes
        paths = [Path(provider.receiver['db_path'])]
        if config.get('activity_state_dir'):
            paths.append(Path(config['activity_state_dir']) / 'topics.json')
        device = bool(request.headers.getlist('authorization'))
        alert_reads = dict(session).get('scope') is None or dict(session).get('alerts_access') is True
        subscriptions = {'conversation': app.state.native_history.subscribe}
        # Each look of the receiver is told to a page. A phone would wake, and read again, every few seconds.
        alert_subscribe = getattr(alerts, 'subscribe_person' if device else 'subscribe', None) if alert_reads else None
        if alert_subscribe:
            subscriptions['alerts'] = alert_subscribe
        async def stream():
            checked, commits, newest = time.monotonic(), None, None
            look = provider.stream_look() if hasattr(provider, 'stream_look') else None
            try:
                async for changed in changes(paths, subscriptions=subscriptions):
                    if await request.is_disconnected():
                        break
                    if look:
                        # Only a notice that names the stream has something of it
                        # to follow. A commit can show after the notice of its
                        # write: a heartbeat that finds one tells it then.
                        try:
                            seen, latest = await run_in_threadpool(look)
                        except (sqlite3.Error, OSError):
                            pass  # The next heartbeat looks again.
                        else:
                            if seen != commits:
                                changed.add('conversation')
                            if latest != newest:
                                changed.add('stream')
                            commits, newest = seen, latest
                    try:
                        # Nothing is written to a device without looking at its grant right before,
                        # and nothing is waited for between this and what is told.
                        if device or time.monotonic() - checked >= 15 or time.time() >= session['expires']:
                            current = await authorize_async(request)
                            checked = time.monotonic()
                            if current['human'] != session['human']:
                                break
                    except HTTPException:
                        yield 'event: expired\ndata: {}\n\n'
                        break
                    if changed:
                        yield f'data: {json.dumps({"changes": sorted(changed)})}\n\n'
                    else:
                        yield ': keepalive\n\n'
            finally:
                if look:
                    look.close()
        return StreamingResponse(stream(), media_type='text/event-stream',
            headers={'Cache-Control':'no-store', 'X-Accel-Buffering':'no'})

    @app.get('/api/interaction/access')
    def shared_access(request: Request):
        if not home_auth.enabled or request.headers.getlist('authorization'):
            raise HTTPException(401, 'Shared browser sign-in required')
        session = authorize(request)
        if dict(session).get('scope') != 'interaction_only':
            raise HTTPException(403, 'Shared conversation grant required')
        return {'csrf': session['csrf'], 'label': session.get('label', 'Your conversation'), 'actor_ref':home_auth.human_ref}

    @app.get('/assets/{name}')
    def asset(name: str, request: Request):
        if name in ('health.css', 'health-ui.js') and computer_health.enabled:
            computer_health.assert_binding()
            data, media = computer_health.assets[name]
            return Response(data, media_type=media)
        if name not in ('health-live.js', 'live.js', 'pair.js', 'pair.css', 'interaction-192.png', 'interaction-512.png', 'app.js', 'requests.js', 'gateway-client.js', 'interface-appearance.js', 'microphone.js', 'voice-stream.js', 'voice-session.js', 'native-conversation.js', 'codex-conversation.js', 'openai-live.js', 'live-usage.js', 'webrtc-native-audio.js', 'voice-output-pcm.js', 'voice-pcm.js', 'visual.js', 'files.js', 'routing_graph.js', 'companion.js', 'avatar-workshop.js', 'voice-studio.js', 'sonic.js', 'pcm-speech.js', 'speech-stream.js', 'live-speech.js', 'markdown-it.min.js', 'markdown.js', 'conversation.js', 'conversation-surface.js', 'conversation-header.js', 'reply-listen.js', 'integrator-stream.js', 'session-workspace.js', 'heartbeat.js', 'timing.js', 'attention.js', 'voice-mode.js', 'style.css', 'markdown-it.LICENSE', 'markdown-it.SOURCE', 'space-grotesk-latin.woff2', 'OFL.txt'):
            raise HTTPException(404)
        version = hashlib.sha256((public / name).read_bytes()).hexdigest()[:16]
        immutable = list(request.query_params.multi_items()) == [('v',version)]
        headers = {'Cache-Control':'public, max-age=31536000, immutable' if immutable else 'public, max-age=0, must-revalidate',
                   'ETag':'"'+version+'"'}
        if request.headers.get('if-none-match') == headers['ETag']:
            return Response(status_code=304,headers=headers)
        return FileResponse(public / name, headers=headers)

    @app.get('/health')
    def health():
        from .voice_admission import HEADER, COVERAGE_HEADER, COVERAGE
        return JSONResponse({'ok': True},headers={HEADER:app.state.voice_admission.header,COVERAGE_HEADER:COVERAGE})

    @app.post('/api/session')
    async def exchange(request: Request):
        if not telegram_launch:
            raise HTTPException(403, 'Use this conversation’s shared sign-in')
        try:
            body = await request.json()
            raw = body['init_data']
            if not isinstance(raw, str):
                raise ValueError()
            human = validator(raw, config['bot_id'])
        except (ValueError, KeyError, TypeError):
            raise HTTPException(401, 'Invalid or expired Telegram launch') from None
        check_binding()
        if not provider.authorized(human):
            raise HTTPException(403, 'This account has no receiving session control grant')
        token, csrf = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
        with database() as db:
            db.execute('DELETE FROM sessions WHERE expires<?', (time.time(),))
            db.execute('INSERT INTO sessions VALUES(?,?,?,?)', (digest(token + binding), human, time.time() + 3600, csrf))
        # Same short-lived, bot/config-bound session, carried explicitly by the
        # authenticated WebView in memory; never persisted in browser storage.
        response = JSONResponse({'ok': True, 'session_token': token})
        response.set_cookie('telecodex_dashboard', token, httponly=True, secure=True,
                            samesite='strict', path=prefix, max_age=3600)
        return response

    @app.get('/api/computer-health')
    def health_snapshot(request: Request):
        authorize(request)
        try:
            result = computer_health.snapshot()
        except HealthUnavailable:
            raise HTTPException(503, 'Computer health binding changed; operator must requalify') from None
        authorize(request)
        return result

    @app.get('/api/interaction/coordination')
    async def coordination_snapshot(request: Request):
        session = await authorize_async(request)
        if dict(session).get('scope') is not None and dict(session).get('coordination_access') is not True:
            raise HTTPException(403, 'This conversation has no budget read grant')
        try:
            result = await coordination.snapshot()
        except (CoordinationUnavailable, OSError, ValueError, KeyError, TypeError, asyncio.TimeoutError):
            raise HTTPException(503, 'Coordination budgets unavailable; no work was started') from None
        session = await authorize_async(request)
        if dict(session).get('scope') is not None and dict(session).get('coordination_access') is not True:
            raise HTTPException(403, 'Budget read grant changed')
        result['can_control'] = budget_control_permission(session)
        return result

    def budget_control_permission(session):
        value = dict(session)
        if (value.get('scope') is not None and
                (value.get('scope') != 'interaction_only' or value.get('coordination_control_access') is not True)):
            return False
        return (coordination_control is not None and coordination_control.permits(session['human'], coordination))

    @app.post('/api/interaction/coordination/control')
    async def coordination_action(request: Request):
        session = await authorize_async(request)
        if not budget_control_permission(session):
            raise HTTPException(403, 'No human funding-control authority is selected')
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        try:
            body = await request.json()
            if (set(body) != {'nonce', 'account_id', 'expected_revision', 'paused'}
                    or not isinstance(body['nonce'], str) or not re.fullmatch('[A-Za-z0-9_-]{16,64}', body['nonce'])
                    or body['account_id'] not in {e['account_id'] for e in coordination.episodes}
                    or not isinstance(body['account_id'], str)
                    or type(body['expected_revision']) is not int or not 0 <= body['expected_revision'] < 2**53-1
                    or type(body['paused']) is not bool):
                raise ValueError()
        except (ValueError, KeyError, TypeError):
            raise HTTPException(400, 'Select an exact current episode control') from None
        # One retained slot per configured root/person (at most8), reusing actions.
        # The signed Matrix journal retains control history; UI receipts do not grow
        # once per click. An unknown slot is never replaced by another action.
        slot = 'coordination:' + digest(body['account_id'])
        def perform():
            current = authorize(request)
            if not budget_control_permission(current):
                raise HTTPException(403, 'Funding control grant changed')
            try:
                coordination.assert_binding()
            except (CoordinationUnavailable, OSError, ValueError):
                raise HTTPException(503, 'Budget binding changed; no control was submitted') from None
            with database() as db:
                db.execute('BEGIN IMMEDIATE')
                row = db.execute('SELECT state,result FROM actions WHERE human=? AND nonce=?', (session['human'], slot)).fetchone()
                if row:
                    retained = json.loads(row['result'])
                    prior = retained['request']
                    if prior['nonce'] == body['nonce']:
                        if prior != body:
                            raise HTTPException(409, 'This action identity already binds another selection')
                        return retained['outcome']
                    if row['state'] in ('requested', 'unconfirmed'):
                        return {'state': 'unconfirmed', 'detail': 'Inspect the retained operator outcome before another control'}
                    if body['expected_revision'] < prior['expected_revision']:
                        raise HTTPException(409, 'Refresh the current control revision')
                # Retire only this adapter's terminal UI slots for roots no longer
                # configured. Signed history remains in the owning Matrix journal.
                active_slots = {'coordination:' + digest(e['account_id']) for e in coordination.episodes}
                for prior_slot in db.execute("SELECT nonce FROM actions WHERE human=? AND nonce LIKE 'coordination:%' AND state IN ('confirmed','rejected')", (session['human'],)):
                    if prior_slot['nonce'] not in active_slots:
                        db.execute('DELETE FROM actions WHERE human=? AND nonce=?', (session['human'], prior_slot['nonce']))
                if row is None and db.execute("SELECT count(*) FROM actions WHERE human=? AND nonce LIKE 'coordination:%'", (session['human'],)).fetchone()[0] >= 8:
                    raise HTTPException(409, 'Inspect retained controls before selecting another episode')
                envelope = {'request': body, 'outcome': {'state': 'unconfirmed'}}
                db.execute('INSERT OR REPLACE INTO actions VALUES(?,?,?,?)',
                           (session['human'], slot, 'requested', json.dumps(envelope)))
            try:
                # Authenticated single request, no provider/native/model operation.
                def reauthorize():
                    try:
                        return budget_control_permission(authorize(request))
                    except HTTPException:
                        return False
                outcome = coordination_control.apply(session['human'], coordination, body, reauthorize=reauthorize)
            except ControlRejected:
                outcome = {'state': 'rejected', 'detail': 'Refresh the selected budget and its authority'}
            except Exception:
                outcome = {'state': 'unconfirmed', 'detail': 'Inspect the retained operator outcome; do not replay'}
            with database() as db:
                db.execute('UPDATE actions SET state=?,result=? WHERE human=? AND nonce=?',
                           (outcome['state'], json.dumps({'request': body, 'outcome': outcome}), session['human'], slot))
            return outcome
        from .speech import retain_io
        result = await retain_io(perform)
        # An owned write finishes and is retained even when the HTTP caller leaves.
        session = await authorize_async(request)
        if not budget_control_permission(session):
            raise HTTPException(403, 'Funding control grant changed; inspect its retained outcome')
        return JSONResponse(result, status_code=202 if result['state'] == 'unconfirmed' else 200)

    @app.get('/api/state')
    def snapshot(request: Request):
        session = authorize(request)
        try:
            result = provider.snapshot()
        except (ProviderUnavailable, OSError, sqlite3.Error):
            raise HTTPException(503, 'Receiving metadata unavailable; retry shortly') from None
        # Recheck grants after native I/O, before any private response.
        authorize(request)
        return {**result, 'csrf': session['csrf']}

    @app.get('/api/traffic')
    def bot_traffic(request: Request):
        authorize(request)
        result = traffic.snapshot() if traffic is not None else {'state': 'not_configured'}
        authorize(request)
        return result

    @app.get('/api/interaction/heartbeat')
    async def heartbeat_status(request:Request):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            value=await run_in_threadpool(provider.heartbeat_status)
        except (ProviderUnavailable,OSError,ValueError):
            raise HTTPException(503,'Heartbeat status unavailable') from None
        await authorize_async(request)
        return value

    @app.post('/api/interaction/heartbeat')
    async def heartbeat_control(request:Request):
        session=await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf',''),session['csrf']):
            raise HTTPException(403,'Action token missing')
        try:
            if len(raw:=await request.body())>1024:raise ValueError('Action too large')
            body=json.loads(raw)
            from starlette.concurrency import run_in_threadpool
            value=await run_in_threadpool(provider.heartbeat_control,body)
        except (ValueError,UnicodeError):
            raise HTTPException(409,'Heartbeat action refused. Refresh status before choosing another action') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(503,'Heartbeat action unconfirmed. Read current status; do not resend automatically') from None
        await authorize_async(request)
        return value

    @app.get('/api/interaction')
    async def interaction_sources(request: Request, delivery: int = 0, native: int = 0, direction: str = 'after', matrix: int | None = None, inbox: int | None = None, responses: int | None = None, publications: int | None = None):
        session = await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            if publications is not None:
                result=await run_in_threadpool(provider.presentation_list,delivery,native,direction,matrix,inbox,responses,publications)
            elif inbox is not None or responses is not None:
                result=await run_in_threadpool(provider.presentation_list,delivery,native,direction,matrix,inbox,responses)
            else:
                result = await run_in_threadpool(provider.presentation_list, delivery, native, direction) if matrix is None else await run_in_threadpool(provider.presentation_list, delivery, native, direction, matrix)
        except (ProviderUnavailable, OSError, ValueError):
            raise HTTPException(503, 'Integrating conversation unavailable; refresh before continuing') from None
        can_files=bool(getattr(provider,'receiver',{}).get('interaction',{}).get('artifact_store')) and (dict(session).get('scope') is None or dict(session).get('scope')=='interaction_only' and dict(session).get('artifact_access') is True)
        from .gateway_client import client_operations
        stream_files='file.read' in client_operations(session)
        files={}
        if can_files:
            try:
                files=await run_in_threadpool(provider.artifacts)
            except (ProviderUnavailable,OSError,ValueError):
                files={'state':'unavailable'}
        await authorize_async(request)
        if result.pop('claude_requires_paired_actor', False) and dict(session).get('_companion_credential', False):
            result['can_select_claude'] = False
        return {**result, 'csrf':session['csrf'],
                'can_decide_requests':dict(session).get('scope') is None or dict(session).get('native_decision_access') is True,
                'presentation_profile':dict(session).get('presentation_profile', companions.default_profile),
                'can_view_coordination':coordination.enabled and (dict(session).get('scope') is None or dict(session).get('coordination_access') is True),
                'can_listen':default_speech is not None,
                'speech_default_provider':default_speech_provider,
                'can_openai_speech_backup':bool(default_speech is not None and default_speech_profile!='openai' and openai_speech is not None and dict(session).get('scope')!='monitor_readonly'),
                'voice_services_default':services_default,
                'avatar_voice_default':'gpt-live-native' if native_avatar_default else None,
                'can_openai_conversation':bool(openai_speech and 'openai' in getattr(provider,'receiver',{}).get('voice',{}).get('transcription_profiles',{}) and dict(session).get('scope')!='monitor_readonly'),
                'openai_can_stream_speech':bool(openai_speech and openai_speech.streaming),
                'openai_speech_live_response':bool(openai_speech and openai_speech.live_response),
                'can_openai_live_result':bool(can_openai_stream_transcribe and config.get('streaming_transcription_openai',{}).get('mode')=='prepared' and 'openai-live' in getattr(provider,'receiver',{}).get('voice',{}).get('transcription_profiles',{}) and dict(session).get('scope')!='monitor_readonly'),
                'can_previous_live_result':bool(can_stream_transcribe and config.get('streaming_transcription',{}).get('mode','prepared')=='prepared' and 'previous-live' in getattr(provider,'receiver',{}).get('voice',{}).get('transcription_profiles',{}) and dict(session).get('scope')!='monitor_readonly'),
                'can_stream_speech':bool(default_speech and default_speech.streaming),
                'can_speak_live_response':bool(default_speech and default_speech.live_response),
                'voice_services_only':'openai' if only_openai else None,
                'previous_can_stream_speech':bool(not only_openai and speech and speech.streaming),
                'previous_can_speak_live_response':bool(not only_openai and speech and speech.live_response),
                'can_download_files':can_files,'can_open_stream_files':stream_files,'artifacts':files,
                'can_speak':bool(getattr(provider, 'receiver', {}).get('voice')),
                'can_converse_native':bool(getattr(app.state,'native_voice_enabled',False) and dict(session).get('scope')!='monitor_readonly'),
                'can_converse_codex':bool(can_codex_voice and dict(session).get('scope')!='monitor_readonly'),
                'can_converse_public_live':bool(can_public_live and dict(session).get('scope')!='monitor_readonly'),
                'can_converse_public_live_responses':bool(can_public_live and config.get('openai_live',{}).get('backend_mode')!='native'
                    and dict(session).get('scope')!='monitor_readonly'),
                'can_converse_public_live_native':bool(can_public_live and (config.get('openai_live',{}).get('native_backend_enabled') is True
                    or config.get('openai_live',{}).get('backend_mode')=='native')
                    and dict(session).get('scope')!='monitor_readonly'),
                'can_session_workspace':workspace_granted(session),
                'can_openai_converse_continuous':bool(can_openai_stream_transcribe and openai_speech
                    and 'openai-live' in getattr(provider,'receiver',{}).get('voice',{}).get('transcription_profiles',{})
                    and config.get('streaming_transcription_openai',{}).get('turn_detection',{}).get('enabled') is True
                    and config.get('streaming_transcription_openai',{}).get('turn_detection',{}).get('continuous') is True
                    and dict(session).get('scope')!='monitor_readonly'),
                'can_converse_continuous':bool(can_stream_transcribe and speech and getattr(provider,'receiver',{}).get('voice')
                    and config.get('streaming_transcription',{}).get('turn_detection',{}).get('enabled') is True
                    and config.get('streaming_transcription',{}).get('turn_detection',{}).get('continuous') is True
                    and dict(session).get('scope') != 'monitor_readonly'),
                'can_converse':bool(can_stream_transcribe and speech and getattr(provider,'receiver',{}).get('voice')
                    and config.get('streaming_transcription',{}).get('turn_detection',{}).get('enabled') is True
                    and dict(session).get('scope') != 'monitor_readonly'),
                'streaming_transcription_mode':config.get('streaming_transcription',{}).get('mode','prepared'),
                'previous_can_stream_transcribe':can_stream_transcribe and bool(getattr(provider,'receiver',{}).get('voice')) and dict(session).get('scope') != 'monitor_readonly',
                'openai_can_stream_transcribe':can_openai_stream_transcribe and bool(getattr(provider,'receiver',{}).get('voice')) and dict(session).get('scope') != 'monitor_readonly',
                'can_stream_transcribe':(can_openai_stream_transcribe if services_default=='openai' else can_stream_transcribe) and bool(getattr(provider,'receiver',{}).get('voice')) and dict(session).get('scope') != 'monitor_readonly'}

    def conversation_draft(db, human, selected_binding):
        row=db.execute('SELECT revision,text FROM conversation_drafts WHERE human=? AND binding=? AND updated>=?',
                       (human,selected_binding,int(time.time())-7*86400)).fetchone()
        return dict(row) if row else {'revision':0,'text':''}

    def write_conversation_draft(human, body):
        with database() as db:
            db.execute('BEGIN IMMEDIATE')
            now=int(time.time())
            db.execute('DELETE FROM conversation_drafts WHERE updated<?',(now-7*86400,))
            saved=conversation_draft(db,human,body['binding'])
            if saved['revision']==body['revision'] and saved['text']!=body['text']:
                if not saved['revision'] and db.execute('SELECT count(*) FROM conversation_drafts').fetchone()[0]>=128:
                    raise HTTPException(503,'Draft sync storage is full')
                saved={'revision':max(now*1000,saved['revision']+1),'text':body['text']}
                db.execute('INSERT OR REPLACE INTO conversation_drafts VALUES(?,?,?,?,?)',
                           (human,body['binding'],saved['revision'],saved['text'],now))
        return saved

    @app.post('/api/interaction/draft')
    async def save_conversation_draft(request: Request):
        session=await authorize_async(request)
        if (dict(session).get('scope')=='monitor_readonly'
                or not secrets.compare_digest(request.headers.get('x-dashboard-csrf',''),session['csrf'])):
            raise HTTPException(403,'Draft access unavailable')
        try:
            body=await request.json()
            if (not isinstance(body,dict) or set(body)!={'binding','revision','text'}
                    or not re.fullmatch(r'[0-9a-f]{64}',body.get('binding') or '')
                    or type(body['revision']) is not int or not 0<=body['revision']<2**53-1
                    or not isinstance(body['text'],str) or '\0' in body['text']
                    or len(body['text'].encode())>32768):
                raise ValueError()
            from starlette.concurrency import run_in_threadpool
            selected=await run_in_threadpool(provider.presentation,'input list 9223372036854775807 after')
        except (ValueError,TypeError):
            raise HTTPException(400,'Invalid draft') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(503,'Draft sync unavailable') from None
        if body['binding']!=selected['binding']:
            raise HTTPException(409,'Conversation changed')
        current=await authorize_async(request)
        if dict(current).get('scope')=='monitor_readonly' or current['human']!=session['human'] or current['csrf']!=session['csrf']:
            raise HTTPException(403,'Draft access changed')
        try:
            return await run_in_threadpool(write_conversation_draft,session['human'],body)
        except sqlite3.Error:
            raise HTTPException(503,'Draft sync unavailable') from None

    @app.get('/api/interaction/inputs')
    @app.get('/api/gateway/v1/originals')
    async def conversation_inputs(request: Request, before: int = 0, direction: str = 'before', draft: str = ''):
        session = await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_inputs, before, direction)
        except ValueError:
            raise HTTPException(400, 'Invalid input history cursor') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(503, 'Message history unavailable; refresh to reconnect') from None
        current=await authorize_async(request)
        viewer = {}
        if isinstance(session, dict) and session.get('scope') in ('monitor_readonly','interaction_only'):
            label = session.get('label')
            if not isinstance(label, str) or not 1 <= len(label) <= 64 or any(ord(c) < 32 for c in label):
                label = 'Selected receiver'
            viewer = {'viewer': {'label': label, 'expires': session['expires']}}
        if (draft=='text' and dict(current).get('scope')!='monitor_readonly' and current['human']==session['human']
                and current['csrf']==session['csrf']):
            with database() as db:
                viewer['conversation_draft']={**conversation_draft(db,session['human'],result['binding']),
                    'owner':digest(f"conversation-draft-owner:{session['human']}")}
        return {**result, 'csrf':session['csrf'], **viewer}

    @app.get('/api/interaction/telegram-inputs')
    async def conversation_telegram_inputs(request: Request, before: int = 0, direction: str = 'before'):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.conversation_telegram_inputs,before,direction)
        except ValueError:
            raise HTTPException(400,'Invalid Telegram observation cursor') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(503,'Telegram observation unavailable; no input was resent') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/inputs/{ident}')
    @app.get('/api/gateway/v1/originals/{ident}')
    async def conversation_input_status(request: Request, ident: str):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_input_status, ident)
        except ValueError:
            raise HTTPException(400, 'Invalid message identity') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(503, 'Message status unconfirmed; check again without resending') from None
        await authorize_async(request)
        return result

    @app.get('/api/gateway/v1/stream')
    async def integrator_stream(request: Request, after: int = 0, before: int | None = None, topic: str | None = None, instructions: str | None = None):
        """stream.events: the paired owner's integrator stream after (or, additively, before) a sequence, of one topic if named, or where named instructions stand."""
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            if instructions is None:
                result = await run_in_threadpool(provider.integrator_stream, after, before=before, topic=topic)
            elif after or before is not None or topic is not None:
                raise ValueError('Invalid stream cursor')
            else:
                result = await run_in_threadpool(provider.stream_instructions, instructions.split(','))
        except ValueError:
            raise HTTPException(400, 'Invalid stream cursor') from None
        except (ProviderUnavailable, OSError, sqlite3.Error):
            raise HTTPException(503, 'Integrator stream unavailable; read again from the same cursor') from None
        await authorize_async(request)
        return JSONResponse(result, headers={'Cache-Control': 'private, no-store'})

    async def stream_read(request, read, *named):
        await authorize_async(request)
        from starlette.concurrency import run_in_threadpool
        try:
            result = await run_in_threadpool(read, *named)
        except ValueError:
            raise HTTPException(404, 'No such stream event') from None
        except LookupError:
            raise HTTPException(410, 'This is no longer kept') from None
        except (ProviderUnavailable, OSError, sqlite3.Error):
            raise HTTPException(503, 'Integrator stream unavailable') from None
        await authorize_async(request)
        return result

    @app.get('/api/gateway/v1/stream/{seq}/text')
    async def stream_text(request: Request, seq: int):
        """event.text: the whole text of one event."""
        return JSONResponse(await stream_read(request, provider.stream_text, seq), headers={'Cache-Control': 'private, no-store'})

    @app.get('/api/gateway/v1/stream/{seq}/files/{sha256}')
    async def stream_file(request: Request, seq: int, sha256: str):
        """file.read: the bytes of one file of an event."""
        from urllib.parse import quote
        ref, data = await stream_read(request, provider.stream_file, seq, sha256)
        return Response(content=data, media_type='application/octet-stream', headers={
            'Cache-Control': 'private, no-store', 'X-Content-Type-Options': 'nosniff',
            'Content-Disposition': "attachment; filename*=UTF-8''" + quote(ref['name'], safe='')})

    @app.get('/api/gateway/v1/originals/{ident}/updates')
    async def conversation_input_updates(request: Request, ident: str):
        """original.updates: native items of one retained original, read through its receipt."""
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            from .gateway_local import LocalClient
            receipt = await run_in_threadpool(provider.conversation_input_status, ident)
            if not isinstance(receipt, dict) or receipt.get('id') != ident:
                raise ProviderUnavailable('Message receipt changed')
            result = await run_in_threadpool(LocalClient(provider).updates, ident,
                                             receipt.get('entry_binding'), receipt.get('local_turn'))
        except ValueError:
            raise HTTPException(400, 'Invalid message identity') from None
        except (ProviderUnavailable, OSError, sqlite3.Error):
            raise HTTPException(503, 'Message updates unavailable; check again without resending') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/inputs/{ident}/trace')
    @app.get('/api/gateway/v1/originals/{ident}/trace')
    async def conversation_input_trace(request: Request, ident: str):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_input_trace, ident)
        except ValueError:
            raise HTTPException(400, 'Invalid message identity') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(503, 'Routing observation unavailable; the input was not resent') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/inputs/{ident}/trace/{source}')
    async def conversation_trace_text(request: Request, ident: str, source: str, offset: int = 0):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_trace_text, ident, source, offset)
        except ValueError:
            raise HTTPException(400, 'Invalid trace text selection') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(503, 'Saved text unavailable; the input was not resent') from None
        await authorize_async(request)
        return result

    def given_ago(request, said):
        """How long ago the person gave it: what their client said when it wrote the request, and what the request took to come in."""
        if type(said) is not int or not 0 <= said <= Provider.LONGEST_AGO:
            raise ValueError('Say in milliseconds how long ago it was given')
        return said + int((time.monotonic() - request.state.came) * 1000)

    @app.post('/api/interaction/inputs')
    @app.post('/api/gateway/v1/originals')
    async def conversation_input_submit(request: Request):
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        try:
            body = await request.json()
            from starlette.concurrency import run_in_threadpool
            require_pin_grant(session,body.get('reply') if isinstance(body,dict) else None)
            if isinstance(body, dict) and dict(session).get('kind') == 'app':
                # Where it was written is what the person accepted, not what the app says.
                body = {**body, 'client': {'surface': 'daimonapp', 'device': session['device']}}
            if isinstance(body, dict) and 'given_ago_ms' in body:
                body = {**body, 'given_ago_ms': given_ago(request, body['given_ago_ms'])}
            result = await run_in_threadpool(
                provider.conversation_input_submit, body,
                private_host_access=not dict(session).get('_companion_credential', False))
        except VisualSelectionInvalid:
            return JSONResponse({'detail':'Select the captured image again. This attempt did not submit a message.','code':'visual_reselection','submission_attempted':False},status_code=400)
        except SubmissionRefused as refused:
            return JSONResponse({'detail':f'Not sent. The Gateway refused this message: {refused.reason}','code':'not_submitted','reason':refused.reason,'submission_attempted':False},status_code=409)
        except (ValueError, UnicodeError):
            raise HTTPException(400, 'Provide one original message of at most 32 KiB') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(503, 'Submission unconfirmed. Check this message status before sending it again') from None
        await authorize_async(request)
        return result

    @app.post('/api/interaction/inputs/{ident}/route')
    async def conversation_input_route(request: Request, ident: str):
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        try:
            body = await request.json()
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_input_route, ident, body)
        except (ValueError, UnicodeError):
            raise HTTPException(400, 'Select one destination for this retained message') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(409, 'Selection unconfirmed or no longer current. Inspect the retained message; nothing was replayed') from None
        await authorize_async(request)
        return result

    @app.post('/api/interaction/inputs/{ident}/retry')
    async def conversation_input_retry(request: Request, ident: str):
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        try:
            body = await request.json()
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(
                provider.conversation_input_retry, ident, body,
                paired=not dict(session).get('_companion_credential', False))
        except (ValueError, UnicodeError):
            raise HTTPException(400, 'Select one saved route that was not sent') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(409, 'Recovery unconfirmed or no longer current. Check saved status without creating another message') from None
        await authorize_async(request)
        return result

    @app.post('/api/interaction/inputs/{ident}/voice-again')
    async def conversation_voice_again(request: Request, ident: str):
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        try:
            body = await request.json()
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_voice_again, ident, body)
        except (ValueError, UnicodeError):
            raise HTTPException(400, 'Select one saved recording and the failure it is for') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(409, 'New transcription unconfirmed. The same request can be repeated; it never transcribes twice') from None
        await authorize_async(request)
        return result

    @app.post('/api/interaction/files')
    @app.post('/api/gateway/v1/files')
    async def conversation_file_upload(request: Request):
        session=await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf',''),session['csrf']):raise HTTPException(403,'Action token missing')
        from .files import MAX_BYTES,FileCapacityError
        from urllib.parse import unquote
        try:
            ref=json.loads(unquote(request.headers.get('x-file-reference',''),errors='strict'))
            chunks=[];size=0
            async for chunk in request.stream():
                size+=len(chunk)
                if size>MAX_BYTES:raise ValueError('File exceeds twenty MiB')
                chunks.append(chunk)
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.conversation_file_upload,b''.join(chunks),ref)
        except FileCapacityError:raise HTTPException(507,'Original file storage reached its receiving limit; existing originals are preserved') from None
        except (ValueError,UnicodeError):raise HTTPException(400,'Original file unavailable, changed or above twenty MiB') from None
        except (ProviderUnavailable,OSError):raise HTTPException(503,'File upload unconfirmed; no work was admitted') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/inputs/{ident}/files/{index}')
    async def conversation_file_download(request: Request,ident:str,index:int):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            ref,data=await run_in_threadpool(provider.conversation_file_read,ident,index)
        except (ValueError,ProviderUnavailable,OSError):raise HTTPException(404,'Original file unavailable') from None
        from urllib.parse import quote
        return Response(content=data,media_type='application/octet-stream',headers={'Cache-Control':'private, no-store','X-Content-Type-Options':'nosniff','Content-Disposition':"attachment; filename*=UTF-8''"+quote(ref['name'],safe='')})

    @app.post('/api/interaction/visual')
    async def conversation_visual(request: Request):
        session=await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf',''),session['csrf']):
            raise HTTPException(403,'Action token missing')
        if request.headers.get('content-type')!='image/png':raise HTTPException(400,'Select one PNG image')
        try:
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.conversation_visual_upload,await request.body(),request.headers.get('x-image-sha256',''))
        except ValueError:raise HTTPException(400,'Image unavailable or invalid. Select a still image of at most 2 MiB and 4 megapixels.') from None
        except (ProviderUnavailable,OSError):raise HTTPException(503,'Image upload unconfirmed. No conversation work was admitted.') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/inputs/{ident}/image')
    async def conversation_visual_image(request: Request,ident:str,index:int=0):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            data=await run_in_threadpool(provider.conversation_visual_image,ident,index)
        except (ValueError,ProviderUnavailable,OSError):raise HTTPException(409,'Selected image unavailable; do not substitute another view') from None
        await authorize_async(request)
        return Response(content=data,media_type='image/png')

    voice_recovery_lock=asyncio.Lock()

    @app.post('/api/interaction/voice/recover')
    async def conversation_voice_recover(request: Request):
        session=await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf',''),session['csrf']):
            raise HTTPException(403,'Action token missing')
        if voice_recovery_lock.locked():
            raise HTTPException(503,'Another recording recovery is still running; check status')
        metadata={key:request.headers.get(header,'') for key,header in
            (('id','x-input-id'),('binding','x-input-binding'),('audio_sha256','x-audio-sha256'),('mime','content-type'))}
        dialogue=request.headers.get('x-foreground-dialogue','')
        try:
            scope=request.headers.get('x-capture-questions')
            if scope is not None:
                if len(scope)>4096:raise ValueError('Capture scope exceeds bound')
                metadata['capture_questions']=json.loads(scope)
                Provider.check_capture_questions(metadata['capture_questions'])
            data=await request.body()
            if not 0<len(data)<=20*1024*1024:raise ValueError('Original exceeds bound')
            from starlette.concurrency import run_in_threadpool
            if voice_recovery_lock.locked():raise ProviderUnavailable('Another original recovery is still running')
            async with voice_recovery_lock:
                plan=await run_in_threadpool(provider.conversation_voice_recover,metadata,data,dialogue)
                result=plan['current']
                if 'command' in plan:
                    from .native_caption_recovery import execute_asr
                    await execute_asr(plan['command'],plan['media'],plan['timeout'])
                    await authorize_async(request)
                    result=await run_in_threadpool(provider.conversation_foreground_complete,
                        metadata['id'],metadata['binding'],dialogue)
        except (ValueError,UnicodeError):
            raise HTTPException(400,'Recording interpretation unconfirmed; keep the same original') from None
        except (ProviderUnavailable,OSError,TimeoutError):
            raise HTTPException(503,'Recording recovery unconfirmed; keep the original and check status') from None
        await authorize_async(request)
        return result

    @app.post('/api/interaction/voice')
    @app.post('/api/gateway/v1/voice')
    @app.post('/api/interaction/voice/limited')
    @app.post('/api/interaction/voice/openai')
    @app.post('/api/interaction/voice/openai/limited')
    @app.post('/api/interaction/voice/previous')
    @app.post('/api/interaction/voice/previous/limited')
    @app.post('/api/interaction/voice/openai-live')
    @app.post('/api/interaction/voice/openai-live/interrupt')
    @app.post('/api/interaction/voice/openai-live/limited')
    @app.post('/api/interaction/voice/previous-live')
    @app.post('/api/interaction/voice/previous-live/limited')
    async def conversation_voice(request: Request):
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        metadata = {key:request.headers.get(header, '') for key, header in
                    (('binding', 'x-input-binding'), ('id', 'x-input-id'),
                     ('audio_sha256', 'x-audio-sha256'), ('mime', 'content-type'))}
        selected_profile=(services_default if request.url.path=='/api/gateway/v1/voice'
            else request.url.path.split('/voice/',1)[-1].split('/')[0])
        profile=selected_profile if selected_profile in ('openai','previous','openai-live','previous-live') else None
        if dict(session).get('kind')=='app':
            metadata['client']={'surface':'daimonapp','device':session['device']}
        ago=request.headers.get('x-given-ago-ms')
        if ago is not None:
            try:metadata['given_ago_ms']=given_ago(request,int(ago) if re.fullmatch('[0-9]{1,15}',ago) else ago)
            except ValueError:raise HTTPException(400,'Say in milliseconds how long ago it was given') from None
        if profile:
            if profile not in getattr(provider,'receiver',{}).get('voice',{}).get('transcription_profiles',{}):
                raise HTTPException(409,'Selected transcription is unavailable; no fallback')
            metadata['transcription_profile']=profile
        if request.url.path.endswith('/interrupt'):
            metadata['avatar_interrupt']=True
        capture_stop = request.headers.get('x-recording-stop')
        if request.url.path.endswith('/limited') and capture_stop not in ('duration_limit','audio_flush_unconfirmed'):
            raise HTTPException(400, 'Limited recording stop reason required')
        if capture_stop is not None:
            if capture_stop not in ('duration_limit','audio_flush_unconfirmed'):raise HTTPException(400, 'Invalid recording stop reason')
            metadata['capture_stop'] = capture_stop
        reply_source = request.headers.get('x-reply-source')
        reply_revision = request.headers.get('x-reply-revision')
        if reply_source is not None or reply_revision is not None:
            metadata['reply'] = {'source':reply_source, 'revision':reply_revision}
            if isinstance(reply_source,str) and reply_source.startswith('context:'):
                # Older receivers reject this source form before ASR rather
                # than silently interpreting context as an explicit answer.
                metadata['reply'].update(source=reply_source[8:], context_only=True)
        require_pin_grant(session,metadata.get('reply'))
        playback=request.headers.get('x-playback-context')
        if playback is not None:
            try:
                if len(playback.encode())>2048:raise ValueError('Playback context exceeds bound')
                metadata['playback']=json.loads(playback)
                Provider.check_playback(metadata['playback'])
            except (ValueError,TypeError):raise HTTPException(400,'Invalid device playback context') from None
        capture_questions=request.headers.get('x-capture-questions')
        if capture_questions is not None:
            try:
                if len(capture_questions.encode())>4096:raise ValueError('Capture questions exceed bound')
                metadata['capture_questions']=json.loads(capture_questions)
                Provider.check_capture_questions(metadata['capture_questions'])
            except (ValueError,TypeError):raise HTTPException(400,'Invalid capture question restriction') from None
        visual=request.headers.get('x-visual-reference')
        if visual is not None:
            try:metadata['visual']=json.loads(visual)
            except (ValueError,TypeError):raise HTTPException(400,'Select one captured visual reference') from None
        files=request.headers.get('x-file-references')
        if files is not None:
            try:
                from urllib.parse import unquote
                if len(files)>32000:raise ValueError('File metadata exceeds bound')
                metadata['files']=json.loads(unquote(files,errors='strict'))
            except (ValueError,TypeError,UnicodeError):raise HTTPException(400,'Select original files again') from None
        try:
            data = await request.body()
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(
                provider.conversation_voice_submit, metadata, data,
                paired=not dict(session).get('_companion_credential', False))
        except RetentionUnavailable as exc:
            raise HTTPException(507, str(exc)) from None
        except VisualSelectionInvalid:
            return JSONResponse({'detail':'Select the captured image again. This attempt did not submit a recording.','code':'visual_reselection','submission_attempted':False},status_code=400)
        except (ValueError, UnicodeError):
            raise HTTPException(400, 'Provide one finalized recording of at most 20 MiB') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(503, 'Voice capture unconfirmed; check its status before retrying this recording') from None
        await authorize_async(request)
        return result

    def workspace_granted(session):
        return dict(session).get('scope') is None or (dict(session).get('scope')=='interaction_only' and dict(session).get('workspace_access') is True)

    def require_session_reply_grant(session,source):
        # A topic-history reply is readable only by a device that can open that
        # session view. Listen adds no audience beyond the existing grant.
        if isinstance(source,str) and source.startswith(('session-message:', 'stream:')) and not workspace_granted(session):
            raise HTTPException(403,'This device has no complete session workspace grant')

    def require_pin_grant(session,reply):
        if isinstance(reply,dict) and str(reply.get('source','')).startswith('session:') and not workspace_granted(session):
            raise HTTPException(403,'This device has no session destination permission')

    @app.get('/api/interaction/sessions')
    @app.get('/api/gateway/v1/topics')
    async def conversation_session_workspace(request: Request, projection: str|None=None, room: str|None=None):
        session=await authorize_async(request)
        if not workspace_granted(session):
            raise HTTPException(403,'This device has no complete session workspace grant')
        if projection not in (None,'holodeck') or room is not None and (
                projection!='holodeck' or re.fullmatch('[a-f0-9]{64}',room) is None):
            raise HTTPException(400,'Select a topic room projection')
        try:
            from starlette.concurrency import run_in_threadpool
            result=(await run_in_threadpool(provider.topic_rooms,room) if projection=='holodeck'
                    else await run_in_threadpool(provider.session_workspace))
        except (ValueError,KeyError,ProviderUnavailable,OSError,sqlite3.Error):
            raise HTTPException(503,'Session list unavailable; no work was started') from None
        session=await authorize_async(request)
        if not workspace_granted(session):
            raise HTTPException(403,'Session workspace grant changed')
        if projection=='holodeck':
            if room is not None and len(result['rooms'])!=1:
                raise HTTPException(404,'Topic room unavailable')
            return JSONResponse(result,headers={'Cache-Control':'private, no-store'})
        return {**result,'default_filter':'all' if config.get('session_workspace',{}).get('default_filter')=='all' else 'recent'}

    @app.get('/api/interaction/commands')
    @app.get('/api/gateway/v1/commands')
    async def conversation_commands(request: Request, source: str|None=None, revision: str|None=None):
        session = await authorize_async(request)
        if (source is None) != (revision is None):
            raise HTTPException(400, 'Select one topic')
        topic = None if source is None else {'source': source, 'revision': revision}
        require_pin_grant(session, topic)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_commands, topic)
        except ValueError:
            raise HTTPException(400, 'Select one topic') from None
        except (KeyError, ProviderUnavailable, OSError, sqlite3.Error):
            raise HTTPException(503, 'Command list unavailable') from None
        require_pin_grant(await authorize_async(request), topic)
        return JSONResponse(result, headers={'Cache-Control':'private, no-store'})

    @app.get('/api/interaction/sessions/{ident}')
    async def conversation_selected_session(request: Request,ident: str,technical: bool=False,
            revision: str|None=None,before: int|None=None,after: int|None=None,
            event: int|None=None,text_offset: int=0,scan: bool=False):
        session=await authorize_async(request)
        if not workspace_granted(session):
            raise HTTPException(403,'This device has no complete session workspace grant')
        try:
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.session_view,ident,technical=technical,
                revision=revision,before=before,after=after,event=event,text_offset=text_offset,scan=scan)
        except (OwnerControlReplyUnavailable,ConnectionError,TimeoutError,sqlite3.OperationalError):
            raise HTTPException(503,'Conversation temporarily unavailable; try reading again') from None
        except (ValueError,KeyError,ProviderUnavailable,OSError,sqlite3.Error):
            raise HTTPException(409,'Selected conversation changed or is unavailable; select it again') from None
        session=await authorize_async(request)
        if not workspace_granted(session):
            raise HTTPException(403,'Session workspace grant changed')
        return result

    from .gateway_client import install as install_gateway_client
    from .home_publisher import HomePublisher
    from .devices import Devices, install as install_devices
    install_devices(app, Devices(companions), authorize_async, lambda request, session:
        secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']))

    @app.get('/pair')
    def pair():
        """Where the person accepts an app as their device."""
        return FileResponse(public / 'pair.html', media_type='text/html')

    install_gateway_client(app, conversation_selected_session, lambda: Path(provider.receiver['db_path']),
                           authorize_async, HomePublisher(config, provider))

    @app.get('/api/interaction/sonic')
    async def conversation_sonic_state(request: Request):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.sonic_activity)
        except (ValueError,KeyError,ProviderUnavailable,OSError,sqlite3.Error):
            raise HTTPException(503,'Session sound state unavailable; conversation work is unchanged') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/artifacts')
    async def conversation_artifacts(request: Request):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.artifacts)
        except (ValueError,ProviderUnavailable,OSError):
            raise HTTPException(409,'Files unavailable; conversation work was not repeated') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/artifacts/{ident}')
    async def conversation_artifact_download(request: Request,ident: str):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            from datetime import datetime
            from urllib.parse import quote
            ref,stream=await run_in_threadpool(provider.artifact_open,ident)
        except (ValueError,ProviderUnavailable,OSError):
            raise HTTPException(409,'File unavailable, expired or changed; the text reply remains available') from None
        try:
            await authorize_async(request)
            deadline=datetime.fromisoformat(ref['expires_at']).timestamp()
            if time.time()>=deadline:
                raise HTTPException(409,'File expired')
        except BaseException:
            stream.close()
            raise
        def chunks():
            checked=0
            try:
                while True:
                    if time.time()>=deadline:
                        raise RuntimeError('Artifact expired during download')
                    if time.monotonic()-checked>=1:
                        authorize(request);checked=time.monotonic()
                    data=stream.read(65536)
                    if not data:break
                    yield data
            finally:
                stream.close()
        return StreamingResponse(chunks(),media_type='application/octet-stream',headers={
            'Content-Disposition':"attachment; filename*=UTF-8''"+quote(ref['name'],safe=''),
            'Content-Length':str(ref['bytes']),'X-Artifact-Sha256':ref['sha256'],
            'X-Content-Type-Options':'nosniff','Cache-Control':'no-store'})

    @app.get('/api/interaction/goals')
    async def conversation_goals(request: Request, before: int = 0):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.goal_controls, before)
        except ValueError:
            raise HTTPException(400, 'Invalid control selection') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(503, 'Goal controls unavailable; nothing was changed') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/goals/{ident}')
    async def conversation_goal_detail(request: Request, ident: str):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.goal_control_detail, ident)
        except ValueError:
            raise HTTPException(400, 'Invalid control selection') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(409, 'Control changed or is unavailable; nothing was changed') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/tasks')
    async def conversation_tasks(request: Request, after: int = 0):
        session=await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.conversation_tasks,after)
        except ValueError:
            raise HTTPException(400,'Invalid task cursor') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(503,'Human tasks unavailable; refresh to reconnect') from None
        await authorize_async(request)
        return {**result,'csrf':session['csrf']}

    @app.get('/api/interaction/tasks/{ident}')
    async def conversation_task_detail(request: Request, ident: str, offset: int = 0, revision: str | None = None):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.conversation_task_detail,ident,offset,revision)
        except ValueError:
            raise HTTPException(400,'Invalid task selection') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(409,'Task changed or is unavailable; refresh its current state') from None
        await authorize_async(request)
        return result

    @app.post('/api/interaction/tasks/{ident}')
    async def conversation_task_dismiss(request: Request, ident: str):
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf',''),session['csrf']):
            raise HTTPException(403,'Action token missing')
        try:
            body = await request.json()
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_task_dismiss,ident,body)
        except ValueError:
            raise HTTPException(400,'Select one current action to dismiss') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(409,'Dismissal unconfirmed or action changed; check its current state') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/internal')
    async def internal_pending(request: Request, after: int = 0):
        session=await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.internal_pending,after)
        except ValueError:
            raise HTTPException(400,'Invalid internal pending cursor') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(503,'Session pending requests unavailable') from None
        await authorize_async(request)
        return {**result,'csrf':session['csrf']}

    @app.get('/api/interaction/internal/{kind}/{ident}')
    async def internal_pending_detail(request: Request, kind: str, ident: str, offset: int = 0, revision: str | None = None):
        await authorize_async(request)
        if kind not in ('requests','tasks'):raise HTTPException(404,'Unknown pending kind')
        try:
            from starlette.concurrency import run_in_threadpool
            method=provider.conversation_request_detail if kind=='requests' else provider.conversation_task_detail
            result=await run_in_threadpool(method,ident,offset,revision,True)
        except ValueError:
            raise HTTPException(400,'Invalid session pending selection') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(409,'Pending item changed; read its current state') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/internal/requests/{ident}/receipt')
    async def internal_pending_receipt(request: Request, ident: str, revision: str):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result=await run_in_threadpool(provider.conversation_decision_receipt,ident,revision,True)
        except ValueError:
            raise HTTPException(400,'Invalid session pending receipt') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(409,'Decision receipt unavailable; nothing was repeated') from None
        await authorize_async(request)
        return result

    @app.post('/api/interaction/internal/{kind}/{ident}')
    async def internal_pending_decide(request: Request, kind: str, ident: str):
        session=await authorize_async(request)
        if kind not in ('requests','tasks'):raise HTTPException(404,'Unknown pending kind')
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf',''),session['csrf']):
            raise HTTPException(403,'Action token missing')
        try:
            body=await request.json()
            # Conversation-only devices keep their existing approval/cancellation restriction.
            if kind=='requests' and dict(session).get('scope')=='interaction_only' and dict(session).get('native_decision_access') is not True and (
                    not isinstance(body,dict) or not isinstance(body.get('action'),dict)
                    or body['action'].get('kind') not in ('answer','option')):
                raise HTTPException(403,'Use Sessions to review this approval or cancellation')
            from starlette.concurrency import run_in_threadpool
            method=provider.conversation_request_decide if kind=='requests' else provider.conversation_task_dismiss
            result=await run_in_threadpool(method,ident,body,True)
        except ValueError:
            raise HTTPException(400,'Select one exact session pending action') from None
        except (ProviderUnavailable,OSError):
            raise HTTPException(409,'Action unconfirmed or changed; inspect its current state before retrying') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/requests')
    @app.get('/api/gateway/v1/requests')
    async def conversation_requests(request: Request, after: int = 0):
        session = await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_requests, after)
        except ValueError:
            raise HTTPException(400, 'Invalid request cursor') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(503, 'Pending requests unavailable; refresh to reconnect') from None
        await authorize_async(request)
        return {**result, 'csrf':session['csrf']}

    @app.get('/api/interaction/requests/{ident}')
    @app.get('/api/gateway/v1/requests/{ident}')
    async def conversation_request_detail(request: Request, ident: str, offset: int = 0, revision: str | None = None):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_request_detail, ident, offset, revision)
        except ValueError:
            raise HTTPException(400, 'Invalid native request selection') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(409, 'Request changed or is unavailable; refresh its current state') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/requests/{ident}/receipt')
    @app.get('/api/gateway/v1/requests/{ident}/receipt')
    async def conversation_decision_receipt(request: Request, ident: str, revision: str):
        await authorize_async(request)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_decision_receipt, ident, revision)
        except ValueError:
            raise HTTPException(400, 'Invalid decision selection') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(409, 'Decision recording unconfirmed; no repeat was submitted') from None
        await authorize_async(request)
        return result

    @app.post('/api/interaction/requests/{ident}')
    @app.post('/api/gateway/v1/requests/{ident}')
    async def conversation_request_decide(request: Request, ident: str):
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        try:
            body = await request.json()
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.conversation_request_decide, ident, body)
        except ValueError:
            raise HTTPException(400, 'Select one exact native request decision') from None
        except (ProviderUnavailable, OSError):
            raise HTTPException(409, 'Decision unconfirmed or request changed. Check its current state before trying again') from None
        await authorize_async(request)
        return result

    @app.get('/api/interaction/part')
    async def interaction_part(request: Request, source: str, revision: str, offset: int = 0):
        require_session_reply_grant(await authorize_async(request), source)
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.presentation_part, source, revision, offset)
        except (OwnerControlReplyUnavailable, ConnectionError):
            raise HTTPException(503, 'Saved message temporarily unavailable; try reading again') from None
        except (ProviderUnavailable, OSError, ValueError):
            raise HTTPException(409, 'Selected result changed or is unavailable; refresh the conversation') from None
        require_session_reply_grant(await authorize_async(request), source)
        return result

    @app.post('/api/interaction/audio')
    @app.post('/api/gateway/v1/speech')
    async def interaction_audio(request: Request):
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        if speech is None:
            raise HTTPException(503, 'Speech output is not configured')
        try:
            body = await request.json()
            if (not isinstance(body, dict) or not {'source','revision','offset'}<=set(body)
                    or set(body)-{'source','revision','offset','stream','speech_provider','speech_backup'}
                    or type(body.get('stream',False)) is not bool
                    or type(body.get('speech_backup',False)) is not bool):
                raise ValueError()
            require_session_reply_grant(session, body['source'])
            profile = body.get('speech_provider',default_speech_profile)
            speech_backup = body.get('speech_backup', False)
            if speech_backup and profile != 'openai':
                raise ValueError('speech_backup applies only to explicit OpenAI speech')
            if (default_speech_profile != 'openai'
                    and request.url.path.endswith('/api/interaction/audio')
                    and profile == 'openai' and not speech_backup):
                guard_detail = ('Refresh the page to use Ratios by default, or choose OpenAI in Settings.'
                                if default_speech_provider == 'local-command'
                                else 'Refresh the page to use the default voice, or choose OpenAI in Settings.')
                raise HTTPException(409, guard_detail)
            if only_openai:
                allowed_profiles = ('local', 'openai') if has_local_command else ('openai',)
                if profile not in allowed_profiles:
                    raise HTTPException(409, 'This voice is no longer available. Choose OpenAI.')
            if profile not in ('current', 'local', 'openai'):
                raise ValueError('Unknown speech profile; no fallback')
            if profile == 'local' and not has_local_command:
                raise ValueError('Local speech profile unavailable; no fallback')
            engine = openai_speech if profile == 'openai' else speech
            if engine is None:
                raise ValueError('Selected speech profile unavailable; no fallback')
            from starlette.concurrency import run_in_threadpool
            canonical = await run_in_threadpool(provider.presentation_part, body['source'], body['revision'], body['offset'])
            if canonical.get('kind')=='integrator_live' and not engine.live_response:
                raise ValueError('Live speech is not selected')
        except (ProviderUnavailable, OSError, ValueError, KeyError, SpeechUnavailable, RenderError):
            raise HTTPException(409, 'Selected result changed or is unavailable; refresh the conversation') from None

        def local_speech_unavailable():
            backup = openai_speech is not None
            detail = ('Ratios could not read this message. You can choose OpenAI in Settings.'
                      if backup else 'Ratios could not read this message. Your text remains available.')
            return JSONResponse(
                {'detail': detail, 'speech_provider': 'local-command',
                 'backup_available': backup, **({'backup_provider': 'openai'} if backup else {})},
                status_code=503,
                headers={'Cache-Control': 'no-store', 'X-Speech-Provider': 'local-command',
                         **({'X-Speech-Backup-Available': 'openai'} if backup else {})},
            )

        expect_local = profile == 'local' or (default_speech_provider == 'local-command' and profile != 'openai')
        local_fallback = getattr(app.state, 'configured_local_profiles', None)
        try:
            if profile=='openai':
                from .voice_studio import configured_profiles
                revision=await run_in_threadpool(app.state.avatar_workshop.voice_for_conversation,
                    session['human'],configured_profiles(config, local_fallback=local_fallback))
                if revision is not None and revision['profile']['provider']=='openai':
                    engine=engine.selected_voice(config,revision)
            elif profile=='local' and hasattr(app.state,'avatar_workshop'):
                from .voice_studio import configured_local_profiles
                local_profiles=configured_local_profiles(config, fallback=local_fallback)
                if local_profiles:
                    try:
                        revision=await run_in_threadpool(app.state.avatar_workshop.voice_for_conversation,
                            session['human'],local_profiles)
                    except ValueError:
                        revision=None
                    if revision is not None and revision['profile']['provider']=='local-command':
                        engine=engine.selected_voice(config,revision)
            actual_provider = engine.receiving_route()['provider']
            if expect_local and actual_provider != 'local-command':
                return local_speech_unavailable()
            # Live and local-command voices generate finite WAV parts. Keep their
            # chunks short (240 chars) and certify a second future boundary from
            # this same canonical window; clients never guess offsets.
            short_parts = (engine.incremental and actual_provider in ('openai-live', 'local-command')
                           and canonical.get('kind') not in ('integrator_live','native_question'))
            part_bound = 240 if short_parts else None
            selected = speech_part(canonical, part_bound) if engine.incremental else canonical
            lookahead = None
            consumed = len(selected['text'])
            if short_parts and selected['next_offset'] is not None and consumed < len(canonical['text']):
                following = {**canonical, 'offset':selected['next_offset'], 'text':canonical['text'][consumed:],
                             'line_start': consumed > 0 and canonical['text'][consumed - 1] == '\n'}
                lookahead = speech_part(following, part_bound)['next_offset']
        except (ProviderUnavailable, OSError, ValueError, KeyError, SpeechUnavailable, RenderError):
            if expect_local:
                return local_speech_unavailable()
            raise HTTPException(409, 'Selected result changed or is unavailable; refresh the conversation') from None
        # Old open master tabs on OpenAI-only installations send speech_provider="openai"
        # without speech_backup and assert X-Speech-Provider === "openai".
        legacy_openai_header = (
            profile == 'openai'
            and body.get('speech_provider') == 'openai'
            and not speech_backup
            and request.url.path.endswith('/api/interaction/audio')
        )
        async def authorize_synthesis():
            require_session_reply_grant(await authorize_async(request), body['source'])

        # Stream is a transport preference. A trusted saved Live choice keeps
        # its exact existing buffered voice before any attempt.
        buffered_choice = getattr(engine, 'frozen_route', None) is not None and not engine.streaming
        streaming = body.get('stream') and not buffered_choice
        if streaming:
            await authorize_synthesis()
        from .voice_admission import admit_voice, VoiceAdmissionError
        try:admit_voice(request.scope)
        except VoiceAdmissionError as error:raise HTTPException(409, str(error)) from None
        if streaming:
            if not engine.streaming or selected.get('kind')=='native_question':
                raise HTTPException(409,'Streaming speech unavailable; use the ordinary reader')
            try:
                encoding = 'pcm_s16le' if engine.receiving_route()['provider'] in PCM_PROVIDERS else 'mp3'
            except (SpeechUnavailable, RenderError, OSError, ValueError, KeyError):
                raise HTTPException(409, 'Speech provider unavailable; no fallback') from None
            async def audio_frames():
                try:
                    async with aclosing(engine.stream(selected)) as frames:
                        async for frame in frames:
                            require_session_reply_grant(await authorize_async(request), body['source'])
                            latest=await run_in_threadpool(provider.presentation_part,body['source'],body['revision'],body['offset'])
                            if latest!=canonical:
                                raise SpeechUnavailable('Presentation source changed')
                            yield json.dumps(frame,separators=(',',':'))+'\n'
                except RetentionUnavailable:
                    yield json.dumps({'type':'error','message':'Original audio retention is full or unavailable. Protected originals remain saved; new speech was stopped.'})+'\n'
                except (SpeechUnavailable,RenderError,ProviderUnavailable,OSError,ValueError,KeyError,TimeoutError,HTTPException):
                    yield json.dumps({'type':'error','message':'Speech stopped. Text remains available; no automatic retry.'})+'\n'
            return StreamingResponse(audio_frames(),media_type='application/x-ndjson',headers={
                'Cache-Control':'no-store','X-Accel-Buffering':'no',
                'X-Speech-Provider':'openai' if legacy_openai_header else actual_provider,'X-Presentation-Source':body['source'],'X-Presentation-Revision':body['revision'],
                'X-Presentation-Offset':str(body['offset']),
                'X-Presentation-Next-Offset':str(selected['next_offset']) if selected['next_offset'] is not None else '',
                'X-Presentation-End-Offset':str(body['offset']+len(selected['text'])),
                'X-Presentation-Text-Sha256':hashlib.sha256(selected['text'].encode()).hexdigest(),
                'X-Presentation-Prefetch':'true','X-Audio-Encoding':encoding,'X-Playback-Observation':'not_observed'})
        try:
            data, rendered = await engine.render(selected, before_synthesis=authorize_synthesis)
        except RetentionUnavailable as exc:
            raise HTTPException(507, str(exc)) from None
        except (SpeechUnavailable, RenderError, ProviderUnavailable, OSError, ValueError, KeyError, TimeoutError):
            if actual_provider == 'local-command':
                return local_speech_unavailable()
            raise HTTPException(409, 'Speech outcome retained; refresh before continuing') from None
        try:
            # Retained text, bindings and correction state are rechecked after synthesis.
            latest = await run_in_threadpool(provider.presentation_part, body['source'], body['revision'], body['offset'])
            if latest != canonical:
                raise SpeechUnavailable('Presentation source changed')
        except (SpeechUnavailable, RenderError, ProviderUnavailable, OSError, ValueError, KeyError, TimeoutError):
            raise HTTPException(409, 'Speech outcome retained; refresh before continuing') from None
        require_session_reply_grant(await authorize_async(request), body['source'])
        rendered_provider = (rendered.get('provider') if isinstance(rendered, dict) else None) or actual_provider
        return Response(data, media_type='audio/wav', headers={
            'X-Speech-Provider':'openai' if legacy_openai_header else rendered_provider,'X-Presentation-Source':body['source'], 'X-Presentation-Revision':body['revision'],
            'X-Presentation-Offset':str(body['offset']),
            'X-Presentation-Next-Offset':str(selected['next_offset']) if selected['next_offset'] is not None else '',
            'X-Audio-Sha256':rendered['audio_sha256'], 'X-Playback-Observation':'not_observed',
            'X-Presentation-End-Offset':str(body['offset']+len(selected['text'])) if engine.incremental and selected.get('kind')!='native_question' else '',
            'X-Presentation-Text-Sha256':hashlib.sha256(selected['text'].encode()).hexdigest() if engine.incremental and selected.get('kind')!='native_question' else '',
            'X-Presentation-Prefetch':'true' if engine.incremental and selected.get('kind')!='native_question' else 'false',
            'X-Presentation-Lookahead-Offset':str(lookahead) if lookahead is not None and selected.get('kind')!='native_question' else ''})

    @app.post('/api/alerts/attention')
    async def launcher_attention(request: Request):
        if not telegram_launch:
            raise HTTPException(403, 'Telegram launch is not configured')
        # Read-only signed-launch route. It mints no control/session credential.
        try:
            body = await request.json()
            if not isinstance(body, dict) or set(body) != {'init_data'} or not isinstance(body['init_data'], str):
                raise ValueError()
            human = validator(body['init_data'], config['bot_id'])
        except (ValueError, KeyError, TypeError):
            raise HTTPException(401, 'Invalid or expired Telegram launch') from None
        check_binding()
        if not provider.authorized(human):
            raise HTTPException(403, 'This account has no receiving alert grant')
        view = alerts.snapshot() if alerts is not None else {'state':'not_configured'}
        result = attention_projection(view, getattr(alerts, 'notices', None))
        check_binding()
        if not provider.authorized(human):
            raise HTTPException(403, 'Receiving grant unavailable')
        return {**result, 'app_url':sessions_selection(config)['web_app']['url'],
                'bot_username':config.get('bot_username')}

    @app.get('/api/interaction/alerts')
    def conversation_alerts(request: Request):
        session = authorize(request)
        if dict(session).get('scope') is not None and dict(session).get('alerts_access') is not True:
            raise HTTPException(403, 'This conversation has no alert read grant')
        try:
            result = alerts.snapshot() if alerts is not None else {'state': 'not_configured'}
        except (OSError, sqlite3.Error, ValueError):
            raise HTTPException(503, 'Alerts receiving state unavailable') from None
        authorize(request)
        # The conversation has what concerns the person; the technical record is of the Sessions page.
        return {**{key: result[key] for key in ('state', 'observed_at', 'observer_state', 'person') if key in result},
                'attention':attention_projection(result, getattr(alerts, 'notices', None)), 'read_only':True}

    @app.get('/api/gateway/v1/alerts')
    def alerts_of_the_person(request: Request, language: str | None = Query(None, max_length=35)):
        authorize(request)
        if alerts is None:
            raise HTTPException(404, 'Alerts are not configured')
        result = alerts.for_person(language)
        authorize(request)
        return JSONResponse(result, headers={'Cache-Control': 'private, no-store'})

    @app.get('/api/alerts')
    def incidents(request: Request):
        session = authorize(request)
        try:
            result = alerts.snapshot() if alerts is not None else {'state': 'not_configured'}
        except (OSError, sqlite3.Error, ValueError):
            raise HTTPException(503, 'Alerts receiving state unavailable') from None
        authorize(request)
        return {**result, 'attention':attention_projection(result, getattr(alerts, 'notices', None)), 'csrf': session['csrf']}

    @app.post('/api/alerts/acknowledge')
    async def acknowledge(request: Request):
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        if alerts is None:
            raise HTTPException(503, 'Alerts are not configured')
        try:
            body = await request.json()
            if not isinstance(body, dict) or set(body) != {'producer_id', 'incident_id', 'request_id'} or any(
                    not isinstance(value, str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,128}', value)
                    for value in body.values()):
                raise ValueError()
        except (ValueError, TypeError):
            raise HTTPException(400, 'Invalid acknowledgment request') from None
        try:
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(alerts.acknowledge,
                body['producer_id'], body['incident_id'], body['request_id'])
        except (AlertsUnavailable, ProviderUnavailable, OSError, ValueError, sqlite3.Error):
            raise HTTPException(503, 'Acknowledgment unconfirmed; refresh before retrying') from None
        await authorize_async(request)
        return result

    @app.post('/api/resume')
    async def resume(request: Request):
        """Resumes what a Stop of an earlier release left stopped. Nothing here stops anything:
        everything is stopped only by the person's own message `/stop all`."""
        session = await authorize_async(request)
        if not secrets.compare_digest(request.headers.get('x-dashboard-csrf', ''), session['csrf']):
            raise HTTPException(403, 'Action token missing')
        try:
            body = await request.json()
            nonce, operation = body['nonce'], body['operation']
            if (set(body) != {'nonce', 'operation'}
                    or not isinstance(nonce, str) or not re.fullmatch(r'[a-zA-Z0-9_-]{16,64}', nonce)
                    or not isinstance(operation, str) or not re.fullmatch(r'[a-zA-Z0-9_-]{1,128}', operation)):
                raise ValueError()
        except (ValueError, KeyError, TypeError):
            raise HTTPException(400, 'Invalid control request') from None
        # Separate action/operation namespaces; never reuse another intent's receipt.
        journal_nonce = 'resume:' + digest(operation + ':' + nonce)
        with database() as db:
            # Claim before the first external effect; a concurrent retry cannot dispatch it twice.
            fresh = db.execute('INSERT OR IGNORE INTO actions VALUES(?,?,?,NULL)',
                               (session['human'], journal_nonce, 'requested')).rowcount == 1
            prior = db.execute('SELECT state,result FROM actions WHERE human=? AND nonce=?',
                               (session['human'], journal_nonce)).fetchone()
        if not fresh:
            return JSONResponse(json.loads(prior['result']) if prior['result'] else
                                {'state': 'unconfirmed', 'detail': 'Inspect control status before another action'},
                                status_code=200 if prior['result'] else 202)
        try:
            # Sync control runs off the event loop; reads stay available during recovery.
            from starlette.concurrency import run_in_threadpool
            result = await run_in_threadpool(provider.resume, nonce, operation)
        except Exception:
            result = {'state': 'unconfirmed', 'detail': 'Resume acknowledgement unavailable; inspect status before retrying'}
        with database() as db:
            db.execute('UPDATE actions SET state=?,result=? WHERE human=? AND nonce=?',
                       (result.get('state', 'unconfirmed'), json.dumps(result), session['human'], journal_nonce))
        return JSONResponse(result, status_code=202)

    return app
