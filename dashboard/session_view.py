"""Bounded, stateless read of one explicitly selected owned native conversation.

No native RPC/model, new transcript store, descendant traversal or file path
from a client. Roles are harness roles, not verified human authorship.
"""
import hashlib
import json
import os
import re
import stat
from collections import deque
from datetime import datetime, timezone
from pathlib import Path

WINDOW=1024*1024
MAX_LINE=2*1024*1024
MAX_ITEMS=80
TEXT_PART=16000
MAX_RESPONSE=512*1024
PORTABLE_START=1 << 46
TIMESTAMP = re.compile(r'(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(?:\.(\d+))?(Z|z|[+-]\d\d:\d\d)')
ROUTED_INSTRUCTION = re.compile(r'^Current instruction: ([a-f0-9-]{36})$', re.MULTILINE)


def _text(value):
    if isinstance(value,str):return value
    if isinstance(value,list):
        return '\n'.join(v['text'] for v in value if isinstance(v,dict)
            and v.get('type') in ('text','input_text','output_text','summary_text')
            and isinstance(v.get('text'),str))
    return ''


def _conversation_input(text, routed_original):
    # Match the native conversation's user-request envelope. Ordinary text is
    # kept as written, including Markdown and paragraph spacing.
    text=text.replace('\r\n','\n')
    if text.lstrip().startswith(('# AGENTS.md instructions','<environment_context>')):
        _,marker,text=text.rpartition('\n\nUser request:\n')
        if not marker:return '', None
    if text.startswith('<codex_internal_context '):
        return '', None
    if text.startswith('[Interaction controller]\n'):
        header,marker,body=text.partition('\nCurrent attributed input:\n')
        instruction=ROUTED_INSTRUCTION.search(header)
        if not marker or not instruction or not routed_original:return '', None
        resolved=routed_original(instruction[1])
        if not resolved:return '', None
        original, input_id=resolved
        if not isinstance(original,str) or not body.startswith(original.replace('\r\n','\n')+'\n'):
            return '', None
        return original, input_id
    return text.partition('\n\nFollow these instructions for this turn:')[0], None



def _unique_fields(pairs):
    fields=dict(pairs)
    if len(fields)!=len(pairs):
        raise ValueError('Repeated result field')
    return fields


def _conversation_answer(text):
    # Match Telecodex's visible_answer projection. Only a trailing Coverage
    # declaration is metadata; quoted, fenced and malformed text is still prose.
    start, end='<daimon-result>', '</daimon-result>'
    visible=text.rstrip()
    if not visible.endswith(end):
        return text
    body, marker, raw=visible.rpartition('\n'+start)
    if not marker:
        if not visible.startswith(start):
            return text
        raw=visible[len(start):]
    try:
        fields=json.loads(raw[:-len(end)],object_pairs_hook=_unique_fields)
    except (ValueError,RecursionError):
        return text
    if (not isinstance(fields,dict) or not {'requests','covered'}<=fields.keys()
            or fields.keys()-{'requests','covered','completed','deferred'}
            or any(not isinstance(items,list) or any(not isinstance(item,str) for item in items)
                   for items in fields.values())):
        return text
    return body.rstrip()


def result_revision(item_id):
    if isinstance(item_id,str) and item_id:
        return hashlib.sha256(item_id.encode()).hexdigest()


def _event(record,technical,routed_original):
    if not isinstance(record,dict):return None
    p=record.get('payload',{})
    if not isinstance(p,dict) or record.get('type')!='response_item':return None
    kind=p.get('type')
    if kind=='message':
        role=p.get('role')
        if role not in ('user','assistant'):return None
        # Private analysis is never the CLI's exposed reasoning summary. Only
        # conversational assistant phases/channels enter either presentation.
        if role=='assistant' and (p.get('channel')=='analysis' or p.get('phase')=='analysis'):return None
        text=_text(p.get('content'))
        input_id=None
        if not technical:
            if role=='user':
                text,input_id=_conversation_input(text,routed_original)
            else:
                text=_conversation_answer(text)
        if not technical and not text.strip():return None
        result={'kind':'message','role':role,'text':text}
        if input_id:result['input_id']=input_id
        if not technical and role=='assistant' and p.get('phase') in (None,'final_answer','final'):
            revision=result_revision(p.get('id'))
            if revision:
                result['result_revision']=revision
        return result
    if not technical:return None
    if kind in ('function_call','custom_tool_call'):
        value=p.get('arguments') if kind=='function_call' else p.get('input')
        return {'kind':'tool_call','role':'tool','name':str(p.get('name','Tool'))[:128],
            'call_id':str(p.get('call_id',''))[:128],
            'text':value if isinstance(value,str) else json.dumps(value,ensure_ascii=False)}
    if kind in ('function_call_output','custom_tool_call_output'):
        value=p.get('output')
        return {'kind':'tool_output','role':'tool','call_id':str(p.get('call_id',''))[:128],
            'text':_text(value) if isinstance(value,(str,list)) else json.dumps(value,ensure_ascii=False)}
    if kind=='reasoning':
        text=_text(p.get('summary'))
        if text:return {'kind':'reasoning_summary','role':'assistant','text':text}
    return None


def read(path,native,*,technical=False,revision=None,before=None,after=None,event=None,text_offset=0,expected_file=None,scan=False,routed_original=None):
    if (type(technical) is not bool or type(scan)is not bool
            or scan and before is None and after is None
            or sum(v is not None for v in (before,after,event))>1):
        raise ValueError('Select one native conversation window')
    for offset in (before,after,event,text_offset):
        if offset is not None and (type(offset) is not int or not 0<=offset<=2**63-1):
            raise ValueError('Invalid native conversation offset')
    if revision is not None and (not isinstance(revision,str) or not re.fullmatch('[a-f0-9]{64}',revision)):
        raise ValueError('Invalid native conversation revision')
    if any(v is not None for v in (before,after,event)) and revision is None:
        raise ValueError('A continuation needs its exact native file revision')
    if text_offset and event is None:raise ValueError('Select one event before reading its next part')
    # The provider has already resolved and admitted this exact owned root.
    # Refuse a final-component link/replacement between resolution and opening.
    fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW)
    with os.fdopen(fd,'rb') as stream:
        info=os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode):raise ValueError('Native history is not a regular file')
        if expected_file is not None and (info.st_dev,info.st_ino)!=expected_file:
            raise ValueError('Native history was replaced before reading')
        header=stream.readline(MAX_LINE+1)
        if len(header)>MAX_LINE or not header.endswith(b'\n'):raise ValueError('Incomplete native history identity')
        first=json.loads(header)
        if not isinstance(first,dict) or first.get('type')!='session_meta' or not isinstance(first.get('payload'),dict) or first['payload'].get('id')!=native:
            raise ValueError('Native history belongs to another session')
        identity=hashlib.sha256(json.dumps([native,info.st_dev,info.st_ino,hashlib.sha256(header).hexdigest()]).encode()).hexdigest()
        if revision is not None and revision!=identity:raise ValueError('Native history changed; select the conversation again')
        start_of_events=stream.tell();end=info.st_size
        # A writer may have appended only part of its final record. Keep the
        # next cursor at the last complete boundary so a later refresh can read
        # that record exactly once when its newline arrives.
        if end>start_of_events:
            stream.seek(end-1)
            if stream.read(1)!=b'\n':
                tail=max(start_of_events,end-MAX_LINE)
                stream.seek(tail);pending=stream.read(end-tail)
                boundary=pending.rfind(b'\n')
                if boundary<0 and tail>start_of_events:
                    raise ValueError('Incomplete native record exceeds the read bound')
                end=tail+boundary+1 if boundary>=0 else start_of_events
        skipped=0;before_scan=False;after_scan=False;scan_before=None
        if event is not None:
            if not start_of_events<=event<end:raise ValueError('Selected event is outside native history')
            if event>start_of_events:
                stream.seek(event-1)
                if stream.read(1)!=b'\n':raise ValueError('Select an exact native record boundary')
            start=event
        elif after is not None:
            if not start_of_events<=after<=end:raise ValueError('Native history cursor is unavailable')
            start=after
            if start>start_of_events and not scan:
                stream.seek(start-1)
                if stream.read(1)!=b'\n':raise ValueError('Select an exact native record boundary')
        else:
            limit=end if before is None else before
            if not start_of_events<=limit<=end:raise ValueError('Earlier native history cursor is unavailable')
            if limit>start_of_events and not scan:
                stream.seek(limit-1)
                if stream.read(1)!=b'\n':raise ValueError('Select an exact native record boundary')
            end=limit;start=max(start_of_events,end-WINDOW)
            if start>start_of_events:
                # Include the record crossing the window start, rather than
                # returning an empty non-progressing page for one long record.
                preceding=max(start_of_events,start-MAX_LINE)
                stream.seek(preceding);prefix=stream.read(start-preceding)
                boundary=prefix.rfind(b'\n')
                if boundary<0 and preceding>start_of_events:
                    # The latest window starts inside a huge record (for
                    # example an inline image). Skip only its fragment, not
                    # the readable messages after it. Earlier scans progress
                    # through that record without loading it into memory.
                    scan_before=preceding;before_scan=True;skipped+=1
                    stream.seek(start);fragment=stream.read(end-start)
                    boundary=fragment.find(b'\n')
                    start=start+boundary+1 if boundary>=0 else end
                else:start=preceding+boundary+1 if boundary>=0 else start_of_events
        latest=after is None and event is None
        stream.seek(start);items=deque();sizes=deque();consumed=0;response_bytes=0
        scan_bound=WINDOW+MAX_LINE if latest else WINDOW
        if after is not None and scan and start>start_of_events:
            stream.seek(start-1);boundary=stream.read(1)==b'\n';stream.seek(start)
            if not boundary:
                fragment=stream.read(min(WINDOW,end-start));consumed+=len(fragment)
                following=fragment.find(b'\n');skipped+=1
                if following>=0:stream.seek(start+following+1);consumed=following+1
                else:after_scan=True
        while stream.tell()<end and consumed<scan_bound and (latest or len(items)<MAX_ITEMS):
            position=stream.tell();line=stream.readline(min(MAX_LINE+1,end-position))
            if len(line)>MAX_LINE or not line.endswith(b'\n'):
                if event is not None:raise ValueError('Selected native record exceeds the read bound')
                skipped+=1;consumed+=len(line)
                # Continue past a complete oversized record if its newline is
                # within this page's remaining byte allowance. Otherwise return
                # a scan cursor, never reinterpret its JSON fragment as a row.
                if not line.endswith(b'\n') and stream.tell()<end:
                    at=stream.tell();tail=stream.read(min(end-at,max(0,scan_bound-consumed)))
                    boundary=tail.find(b'\n')
                    if boundary>=0:stream.seek(at+boundary+1);consumed+=boundary+1
                    else:consumed+=len(tail);after_scan=True
                elif not line.endswith(b'\n'):after_scan=True
                if latest and not items and scan_before is None:scan_before=position
                continue
            consumed+=len(line)
            try:record=json.loads(line)
            except (ValueError,UnicodeError):skipped+=1;continue
            value=_event(record,technical,routed_original)
            if event is not None and value is None:raise ValueError('Selected native event is not exposed in this view')
            if value is None:continue
            text=value.pop('text');size=len(text)
            if event is not None and text_offset>size:raise ValueError('Native event text offset is unavailable')
            offset=text_offset if event is not None else 0
            part=text[offset:offset+TEXT_PART]
            item={**value,'id':hashlib.sha256(f'{identity}:{position}:'.encode()+line).hexdigest()[:32],
                'position':position,'next_position':stream.tell(),'timestamp':str(record.get('timestamp',''))[:64],
                'text':part,'offset':offset,'next':offset+len(part),'characters':size,'more':offset+len(part)<size}
            encoded=len(json.dumps(item,ensure_ascii=False).encode())
            if not latest and response_bytes+encoded>MAX_RESPONSE:stream.seek(position);break
            response_bytes+=encoded;items.append(item);sizes.append(encoded)
            if latest:
                while len(items)>MAX_ITEMS or response_bytes>MAX_RESPONSE:
                    items.popleft();response_bytes-=sizes.popleft()
            if event is not None:break
        following=stream.tell()
        if latest and items:start=items[0]['position']
        if scan_before is not None:start=scan_before
        fresh=os.fstat(stream.fileno())
        if (fresh.st_dev,fresh.st_ino)!=(info.st_dev,info.st_ino) or fresh.st_size<info.st_size:
            raise ValueError('Native history changed while reading')
    return {'schema':'daimon.session-view/v1','revision':identity,'technical':technical,'items':list(items),
        'before':start,'after':following,'before_scan':before_scan,'after_scan':after_scan,
        'has_earlier':start>start_of_events,
        'more':following<end,'skipped_records':skipped,
        'links_input_ids':routed_original is not None and not technical,
        'role_meaning':'Harness message roles; input can include attributed context, not verified human speech.',
        'source_meaning':'Read-only selected native history; no work, routing, hearing or hidden reasoning is established.'}


def portable_binding(db, session, human, harness, *, codex_predecessor=None):
    generation = db.execute('''SELECT g.generation FROM conversation_entry_generations g
        JOIN sessions s ON s.id=g.session_id JOIN users u ON u.tg_user_id=s.creator_user_id
        WHERE g.session_id=? AND s.creator_user_id=? AND u.allowed=1''',
        (session, human)).fetchone()
    if generation is None:
        raise ValueError('Portable conversation binding is unavailable')
    binding = [session, human, harness, generation[0]]
    if codex_predecessor:
        binding.extend(('codex-history-v1', codex_predecessor))
    return generation[0], hashlib.sha256(json.dumps(binding).encode()).hexdigest()


def read_handoff_acknowledgements(db, session, human):
    """Recent attributed assistant messages from the Gateway publication journal."""
    view = db.execute("""SELECT 1 FROM sqlite_schema
        WHERE type='view' AND name='visible_handoff_acknowledgements'""").fetchone()
    if view is None:
        return []
    rows = db.execute("""SELECT id, generation, body, completed_at, clarification_pending
        FROM visible_handoff_acknowledgements
        WHERE session_id=? AND human_id=? ORDER BY id DESC LIMIT 16""", (session, human))
    return [
        {
            'id': f'handoff-ack:{generation}:{publication}',
            'kind': 'message',
            'role': 'assistant',
            'text': text,
            'timestamp': completed,
            'handoff_acknowledgement': True,
            **({'reply': {
                'source': f'handoff-ack:{publication}',
                'revision': hashlib.sha256(f'handoff-ack:{publication}:{generation}'.encode()).hexdigest(),
            }} if pending else {}),
        }
        for publication, generation, text, completed, pending in reversed(rows.fetchall())
    ]


def _instant(value):
    """A comparable UTC instant from an RFC 3339 journal time, else None."""
    if not isinstance(value, str):
        return None
    match = TIMESTAMP.fullmatch(value.strip())
    if match is None:
        return None
    fraction = '.' + (match[2] + '000000')[:6] if match[2] else ''
    zone = '+00:00' if match[3] in ('Z', 'z') else match[3]
    try:
        return datetime.fromisoformat(match[1] + fraction + zone).astimezone(timezone.utc)
    except ValueError:
        return None


def _latest(*values):
    known = [(_instant(value), value) for value in values]
    known = [pair for pair in known if pair[0] is not None]
    return max(known, key=lambda pair: pair[0])[1] if known else None


def _columns(db, table):
    return {row[1] for row in db.execute(f'PRAGMA table_info({table})')}


def _estimated_publication_time(db, session, human, chat, publication, anchor_started,
                                message, timed):
    """Latest known time not after a publication written before created_at existed.

    Lower bounds only: the anchor turn existed when it was published; the latest
    earlier publication of the same session with a known time; and the latest
    capture of a Telegram original in the same chat with a smaller message id
    (Telegram message ids grow monotonically within a chat)."""
    known = f"""(e.kind IN ('portable_topic_original','portable_topic_exchange')
        {'OR e.created_at IS NOT NULL' if timed else ''})"""
    created = 'e.created_at' if timed else 'NULL'
    earlier = db.execute(f"""SELECT {created}, e.kind, t.started_at, t.completed_at
        FROM topic_publications e JOIN turns t ON t.id=e.local_turn
        WHERE +e.session_id=? AND e.id<? AND e.id>=?-4096 AND {known}
        ORDER BY e.id DESC LIMIT 4""", (session, publication, publication)).fetchall()
    bounds = [anchor_started]
    for created_at, kind, started, completed in earlier:
        bounds.append(created_at or (completed or started if kind == 'portable_topic_exchange' else started))
    if message is not None and chat is not None:
        bounds.append(db.execute("""SELECT max(created_at) FROM interaction_sources
            WHERE human_id=? AND origin_chat=? AND origin_message<? AND channel LIKE 'telegram:%'""",
            (human, chat, message)).fetchone()[0])
    return _latest(*bounds)


def read_console_replies(db, session, human, generation, chat=None):
    timed = 'created_at' in _columns(db, 'topic_publications')
    parts = db.execute("""SELECT 1 FROM sqlite_schema
        WHERE type='table' AND name='topic_publication_parts'""").fetchone() is not None
    message = ("""(SELECT min(x.message_id) FROM topic_publication_parts x
        WHERE x.publication=p.id AND x.message_id IS NOT NULL)""" if parts else 'NULL')
    rows = db.execute(f"""SELECT p.id, substr(p.body,1,4000), {'p.created_at' if timed else 'NULL'},
            t.started_at, {message}
        FROM topic_publications p JOIN turns t ON t.id=p.local_turn
        WHERE p.session_id=?1 AND p.human_id=?2 AND p.kind='notice' AND p.source LIKE 'console:%'
          AND p.phase IN ('ready','publishing','sent','not_selected','uncertain')
          AND t.session_id=p.session_id AND t.from_user_id=p.human_id
          AND t.execution_harness='claude' AND t.execution_generation=?3
          -- The latest native thread of this generation, read once.
          AND t.native_thread_id=(SELECT latest.native_thread_id FROM turns latest
            WHERE latest.session_id=?1 AND latest.execution_harness='claude'
              AND latest.execution_generation=?3 AND latest.native_thread_id IS NOT NULL
            ORDER BY latest.id DESC LIMIT 1)
          AND length(trim(p.body))>0
        ORDER BY p.id DESC LIMIT 16""", (session, human, generation)).fetchall()
    items = []
    for ident, body, created, started, message in reversed(rows):
        text = _conversation_answer(body)
        if text.strip():
            item = {'id':f'console-reply:{generation}:{ident}', 'kind':'message',
                    'role':'assistant', 'text':text}
            if _instant(created) is not None:
                item['timestamp'] = created
            else:
                estimate = _estimated_publication_time(db, session, human, chat, ident,
                                                       started, message, timed)
                if estimate is not None:
                    item.update(timestamp=estimate, timestamp_estimated=True)
            items.append(item)
    return items


def read_portable(db, session, human, harness, *, technical=False, revision=None,
                  before=None, after=None, event=None, text_offset=0, scan=False,
                  codex_predecessor=None):
    """Project accepted human exchanges from the owning Gateway journal."""
    if (type(technical) is not bool or scan
            or sum(v is not None for v in (before, after, event)) > 1):
        raise ValueError('Select one portable conversation window')
    for offset in (before, after, event, text_offset):
        if offset is not None and (type(offset) is not int or not 0 <= offset < 2**63):
            raise ValueError('Invalid portable conversation offset')
    if text_offset and event is None:
        raise ValueError('Select a portable event for text continuation')
    generation, identity = portable_binding(db, session, human, harness,
                                            codex_predecessor=codex_predecessor)
    if (revision is not None or any(v is not None for v in (before, after, event))) and revision != identity:
        raise ValueError('Portable conversation binding changed')
    # Only an accepted human original can create an ordinary conversation pair.
    # Local dependencies and their returns have their own frozen audience.
    ownership = """i.session_id=? AND s.human_id=? AND i.phase='accepted'
          AND t.session_id=i.session_id AND t.from_user_id=s.human_id
          AND t.execution_harness=? AND t.execution_generation=?"""
    human_original = "NOT EXISTS (SELECT 1 FROM interaction_session_authors a WHERE a.input_id=s.id)"
    accepted = """FROM interaction_instructions i
        JOIN interaction_sources s ON s.id=i.input_id
        JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')"""
    live_correction = """t.execution_harness='claude'
          AND r.item_id LIKE ('claude-correction:'||i.id||':%')"""
    final = f"""r.local_turn=t.id AND r.native_thread=t.native_thread_id
          AND r.native_turn=json_extract(i.doc,'$.native_turn')
          AND length(trim(r.body))>0
          AND ((r.item_id='final' AND t.status='completed' AND NOT EXISTS (
                SELECT 1 FROM interaction_results live WHERE live.local_turn=t.id
                AND live.native_thread=t.native_thread_id AND live.native_turn=r.native_turn
                AND live.item_id LIKE ('claude-correction:'||i.id||':%')))
               OR ({human_original} AND {live_correction}))"""
    answer_time = f"""CASE WHEN {live_correction} THEN
          (SELECT m.observed_at FROM interaction_native_messages m WHERE m.native_thread=r.native_thread
           AND m.native_turn=r.native_turn AND m.item_id=r.item_id)
          ELSE t.completed_at END"""
    # An older Gateway can serve this dashboard during a rolling update. Its
    # selected answer remains readable before it exposes the scoped request view.
    has_request_view = db.execute("""SELECT 1 FROM sqlite_schema
        WHERE type='view' AND name='visible_portable_report_requests'""").fetchone()
    # Read this conversation's visible requests once. Joined as a view, SQLite
    # evaluates every report in the store again for each history query below.
    visible = [int(row[0]) for row in db.execute('''SELECT id FROM visible_portable_report_requests
        WHERE session_id=? AND human_id=?''', (session, human))] if has_request_view else []
    handoff_view = f'''(SELECT id,source,session_id,human_id,local_turn,body FROM topic_publications
        WHERE id IN ({','.join(map(str, visible))}))'''
    source = f"""{accepted} JOIN interaction_results r ON {final}
        LEFT JOIN topic_publications p ON p.kind='portable_report' AND p.source=r.id
          AND p.session_id=i.session_id AND p.human_id=s.human_id AND p.local_turn=t.id
        LEFT JOIN topic_publications selected ON p.id IS NOT NULL AND selected.kind='portable_report_request'
          AND selected.source=p.source AND selected.session_id=p.session_id
          AND selected.human_id=p.human_id AND selected.local_turn=p.local_turn
        LEFT JOIN {handoff_view} handoff ON p.id IS NOT NULL AND handoff.source=r.id
          AND handoff.session_id=p.session_id AND handoff.human_id=p.human_id AND handoff.local_turn=p.local_turn
        WHERE {ownership} AND ({human_original}
          OR (p.id IS NOT NULL AND (selected.id IS NULL OR handoff.id IS NOT NULL)))"""
    scope = (session, human, harness, generation)
    # Keep outstanding originals separate from the append-only result cursor.
    # A final result can arrive out of order and still has its own position.
    pending_items = []
    unconfirmed_items = []
    original_id = """CASE WHEN s.channel='conversation' THEN s.event_id
        WHEN s.channel LIKE 'telegram:%' THEN 'telegram:'||s.update_id END"""
    start = PORTABLE_START if codex_predecessor else 0
    history = f"""SELECT r.rowid+{start} AS sequence,t.started_at AS started,
        {answer_time} AS completed,
        CASE WHEN p.id IS NULL THEN json_extract(s.doc,'$.text') ELSE handoff.body END AS original,
        r.body AS answer,{original_id} AS input_id,handoff.id IS NOT NULL AS handoff,
        t.execution_harness AS harness {source}"""
    if codex_predecessor:
        history += f""" UNION ALL
            SELECT t.id,t.started_at,t.completed_at,json_extract(s.doc,'$.text'),
                   t.assistant_text,{original_id},0,'codex'
            {accepted}
            JOIN sessions k ON k.id=t.session_id
            WHERE i.session_id=?1 AND i.phase='accepted' AND s.human_id=?2
              AND k.creator_user_id=?2 AND t.from_user_id=?2
              AND t.execution_harness='codex' AND t.native_thread_id=?5
              AND (t.execution_generation=?4 OR t.execution_generation IS NULL)
              AND t.status='completed' AND length(trim(t.assistant_text))>0
              AND t.id < {PORTABLE_START} AND t.id<COALESCE((
                SELECT min(first.id) FROM turns first WHERE first.session_id=k.id
                  AND first.from_user_id=?2 AND first.execution_harness=?3
                  AND first.execution_generation=?4),{PORTABLE_START})
              AND {human_original}
              AND json_type(s.doc,'$.tribu_source') IS NOT 'object'
              AND (s.channel='conversation' OR (s.channel LIKE 'telegram:%'
                AND s.origin_chat=k.chat_id AND s.origin_thread=k.thread_id
                AND s.update_id IS NOT NULL AND s.origin_message IS NOT NULL))
              AND NOT EXISTS (SELECT 1 FROM interaction_instructions earlier
                JOIN interaction_sources previous ON previous.id=earlier.input_id
                WHERE earlier.session_id=i.session_id AND earlier.sequence<i.sequence
                  AND earlier.phase='accepted' AND json_extract(earlier.doc,'$.local_turn')=t.id
                  AND previous.human_id=s.human_id
                  AND NOT EXISTS (SELECT 1 FROM interaction_session_authors a WHERE a.input_id=previous.id)
                  AND json_type(previous.doc,'$.tribu_source') IS NOT 'object'
                  AND (previous.channel='conversation' OR (previous.channel LIKE 'telegram:%'
                    AND previous.origin_chat=k.chat_id AND previous.origin_thread=k.thread_id
                    AND previous.update_id IS NOT NULL AND previous.origin_message IS NOT NULL)))"""
        scope += (codex_predecessor,)
    if event is None and before is None:
        chat, topic = db.execute('SELECT chat_id,thread_id FROM sessions WHERE id=?', (session,)).fetchone()
        dispatch_binding = hashlib.sha256(json.dumps(
            [human, {'chat_id':chat, 'thread_id':topic}, session, generation],
            ensure_ascii=False, separators=(',', ':')).encode()).hexdigest()
        running_here = """t.status='running' AND t.session_id=i.session_id
            AND t.from_user_id=s.human_id AND t.execution_harness=?3 AND t.execution_generation=?4"""
        native_receipt = """i.phase='submitting'
            AND json_extract(i.doc,'$.native_input_accepted')=1
            AND json_extract(i.doc,'$.native_thread')=t.native_thread_id"""
        pending = db.execute(f"""SELECT i.id,COALESCE(s.created_at,t.started_at),
                substr(json_extract(s.doc,'$.text'),1,1001),{original_id},
                CASE WHEN {native_receipt} AND {running_here} THEN 'accepted' ELSE i.phase END,
                coalesce(json_extract(i.doc,'$.native_tool_declined'),0),
                json_extract(i.doc,'$.subscription_limit'),t.status
            FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id
            LEFT JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
            WHERE i.session_id=?1 AND s.human_id=?2 AND {human_original}
            AND (((i.phase='accepted' OR ({native_receipt})) AND {running_here}
                  AND NOT EXISTS (SELECT 1 FROM interaction_results r WHERE {final}))
                OR ((i.phase IN ('queued','submitting','steering','retained_unsent','uncertain')
                  OR (i.phase='rejected' AND json_type(i.doc,'$.subscription_limit')='object'))
                  -- Gateway carried this unsent original into a later turn as late
                  -- context; it keeps retained_unsent but is no longer waiting.
                  AND NOT (i.phase='retained_unsent'
                    AND json_extract(i.doc,'$.late_context.state') IS 'delivered_as_late_context')
                  AND json_extract(i.doc,'$.target_execution.harness')=?3
                  AND json_extract(i.doc,'$.target_execution.revision')=?5
                  AND ((s.origin_chat=?6 AND s.origin_thread=?7 AND s.channel LIKE 'telegram:%'
                    AND s.update_id IS NOT NULL AND s.origin_message IS NOT NULL
                    AND json_type(s.doc,'$.tribu_source') IS NOT 'object')
                    OR (s.channel='conversation'
                      AND ((i.phase='uncertain' AND json_extract(i.doc,'$.native_tool_declined')=1)
                        OR json_type(i.doc,'$.subscription_limit')='object')
                      AND t.status='failed' AND t.session_id=i.session_id
                      AND t.from_user_id=s.human_id AND t.execution_harness=?3
                      AND t.execution_generation=?4))))
            ORDER BY i.sequence DESC LIMIT 16""", (*scope[:4], dispatch_binding, chat, topic))
        for instruction, started, text, input_id, phase, tool_declined, limit, status in reversed(pending.fetchall()):
            if isinstance(text, str) and text.strip():
                if len(text)>1000:text=text[:1000]+'…'
                # An uncertain original whose turn has ended waits for nothing:
                # it keeps its capture time and delivery label in the history.
                waiting = phase != 'uncertain' or status == 'running'
                kind = 'pending' if waiting else 'unconfirmed'
                item_id = hashlib.sha256(f'{identity}:{kind}:{instruction}'.encode()).hexdigest()[:32]
                item = {'id':item_id,'kind':'message','role':'user','text':text,
                        'timestamp':started,'pending':waiting,'portable_phase':phase}
                if input_id:item['input_id']=input_id
                if tool_declined:item['native_tool_declined']=True
                if limit:item['subscription_limit']=json.loads(limit)
                (pending_items if waiting else unconfirmed_items).append(item)
        pending_items = pending_items[-8:]
        unconfirmed_items = unconfirmed_items[-8:]
        has_early_view = db.execute("""SELECT 1 FROM sqlite_schema
            WHERE type='view' AND name='visible_portable_handoff_inputs'""").fetchone()
        if has_early_view:
            handoffs = db.execute("""SELECT h.source,t.started_at,substr(h.body,1,1001)
                FROM visible_portable_handoff_inputs h JOIN turns t ON t.id=h.local_turn
                WHERE h.session_id=? AND h.human_id=? AND t.execution_harness=?
                  AND t.execution_generation=? AND t.status='running'
                ORDER BY h.id DESC LIMIT 8""", scope[:4])
            for instruction, started, text in reversed(handoffs.fetchall()):
                if len(text) > 1000:
                    text = text[:1000] + '…'
                item_id = hashlib.sha256(f'{identity}:handoff:{instruction}'.encode()).hexdigest()[:32]
                pending_items.append({'id':item_id,'kind':'message','role':'assistant','text':text,
                                      'timestamp':started,'pending':True,'handoff':True})
            pending_items.sort(key=lambda item: item['timestamp'] or '')
            pending_items = pending_items[-8:]
    ordered = after is not None
    bound = after // 2 if ordered else (before // 2 if before is not None else 2**62)
    order = 'ASC' if ordered else 'DESC'
    if event is not None:
        where, bound = 'sequence=?', event // 2
    else:
        where = 'sequence>=?' if ordered else 'sequence<=?'
    rows = db.execute(f'''SELECT * FROM ({history}) WHERE {where}
        ORDER BY sequence {order} LIMIT {MAX_ITEMS + 1}''', (*scope, bound))
    items = deque()
    total = 0
    examined_through = after
    for sequence, started, completed, original, answer, input_id, handoff, source_harness in rows:
        pair = [(sequence * 2, 'assistant' if handoff else 'user', started, original),
                (sequence * 2 + 1, 'assistant', completed, _conversation_answer(answer))]
        for position, role, timestamp, text in (pair if ordered else reversed(pair)):
            if (event is not None and position != event
                    or after is not None and position < after
                    or before is not None and position >= before):
                continue
            if not isinstance(text, str) or not text.strip():
                if ordered:examined_through=position+1
                continue
            if text_offset > len(text):
                raise ValueError('Portable event text offset is unavailable')
            part = text[text_offset:text_offset+TEXT_PART]
            item = {'kind':'message', 'role':role, 'position':position, 'next_position':position+1,
                    'id':hashlib.sha256(f'{identity}:{position}'.encode()).hexdigest()[:32],
                    'timestamp':timestamp, 'harness':source_harness, 'text':part, 'offset':text_offset,
                    'next':text_offset+len(part), 'characters':len(text),
                    'more':text_offset+len(part)<len(text)}
            if role=='user' and input_id:item['input_id']=input_id
            total += len(json.dumps(item, ensure_ascii=False).encode())
            if len(items) == MAX_ITEMS or total > MAX_RESPONSE:
                break
            (items.append if ordered else items.appendleft)(item)
            if ordered:examined_through=position+1
        else:
            continue
        break
    if event is not None and not items:
        raise ValueError('Selected portable event is unavailable')
    first = items[0]['position'] if items else bound * 2 if ordered else 0
    following = (examined_through if ordered else
                 items[-1]['next_position'] if items else 0)
    earlier = db.execute(f'SELECT 1 FROM ({history}) WHERE sequence*2<? LIMIT 1', (*scope, first)).fetchone()
    newer = db.execute(f'SELECT 1 FROM ({history}) WHERE sequence*2+1>=? LIMIT 1', (*scope, following)).fetchone()
    console_replies = []
    if harness == 'claude' and event is None and before is None:
        console_replies = read_console_replies(
            db, session, human, generation,
            db.execute('SELECT chat_id FROM sessions WHERE id=?', (session,)).fetchone()[0])
    if earlier:
        # Older pages are read later by position. A reply or original earlier
        # than this page would land out of order, so it waits for no page.
        times = [_instant(item['timestamp']) for item in items]
        times = [value for value in times if value is not None]
        if times:
            earliest = min(times)
            def within(item):
                value = _instant(item.get('timestamp'))
                return value is not None and value >= earliest
            console_replies = [item for item in console_replies if within(item)]
            unconfirmed_items = [item for item in unconfirmed_items if within(item)]
    return {'schema':'daimon.session-view/v1', 'revision':identity, 'technical':technical,
            'items':list(items), 'pending_items':pending_items, 'unconfirmed_items':unconfirmed_items,
            'handoff_acknowledgements':read_handoff_acknowledgements(db, session, human)
                if event is None and before is None else [],
            'console_replies':console_replies,
            'links_input_ids':not technical, 'before':first, 'after':following, 'has_earlier':bool(earlier),
            'more':bool(newer), 'before_scan':False, 'after_scan':False, 'skipped_records':0,
            'role_meaning':'Human originals, selected attributed handoffs and retained assistant responses.',
            'source_meaning':'Read-only portable conversation history.'}
