"""Isolated real-tmux smoke test. Never launches a provider CLI."""
import json, os, shutil, pathlib, sqlite3, subprocess, tempfile, threading, time, re, pty, fcntl, termios, struct
binary = pathlib.Path(__file__).resolve().parents[1] / 'target/debug/micromanager'
with tempfile.TemporaryDirectory(prefix='ad-', dir='/tmp') as root:
    root = pathlib.Path(root)
    (root/'bin').mkdir()
    (root/'socket').mkdir(mode=0o700)
    fake=root/'bin/claude'
    # Like Codex, the fake agent turns on mouse reporting (any-event + SGR).
    fake.write_text('#!/bin/sh\nprintf "\\033[?1003h\\033[?1006h"\nprintf "READY> "\nwhile IFS= read -r line; do printf "%s\\n" "$line" >> "$TEST_LOG"; printf "READY> "; done\n')
    fake.chmod(0o755)
    # Count tmux invocations: each spawned process costs endpoint-security inspection.
    real_tmux=shutil.which('tmux')
    (root/'bin/tmux').write_text('#!/bin/sh\necho x >> "%s"\nexec "%s" "$@"\n'%(root/'tmux-calls',real_tmux))
    (root/'bin/tmux').chmod(0o755)
    opener=root/'bin/opener'
    opener.write_text('#!/bin/sh\nprintf "%s" "$1" > "$OPEN_LOG"\n')
    opener.chmod(0o755)
    env=dict(os.environ,TMUX_TMPDIR=str(root/'socket'),XDG_DATA_HOME=str(root/'data'),PATH=str(root/'bin')+':'+os.environ['PATH'],TEST_LOG=str(root/'input'),MICROMANAGER_OPEN_COMMAND=str(root/'bin/opener'),OPEN_LOG=str(root/'opened'),CLAUDE_CONFIG_DIR=str(root/'claude-config'))
    env.pop('TMUX',None)
    def run(*args): return subprocess.check_output(args,env=env,text=True).strip()
    def tm(*args): return run('tmux','-L','micromanager',*args)
    coordinator=None
    client=None
    master=None
    try:
        run('tmux','-f','/dev/null','new-session','-d','-s','personal')
        tm('-f','/dev/null','new-session','-d','-s','agents','-x','160','-y','40')
        tm('set-option','-t','agents','@micromanager','1')
        run(str(binary),'reconcile')
        coordinator=subprocess.Popen([str(binary),'coordinate'],env=env)
        run(str(binary),'new','claude',str(root),'Test agent')
        con=sqlite3.connect(root/'data/micromanager/state.db')
        agent,pane,win=con.execute('select id,pane,win from agents').fetchone()
        assert len(tm('list-panes','-t',win).splitlines())==3
        time.sleep(.7)
        assert con.execute('select archived from agents where id=?',(agent,)).fetchone()[0]==0
        con.execute('update agents set archived=1,status="exited" where id=?',(agent,));con.commit()
        run(str(binary),'reconcile')
        assert con.execute('select archived from agents where id=?',(agent,)).fetchone()[0]==0
        run(str(binary),'navigation')
        assert tm('show-options','-v','-t','agents','key-table')=='micromanager'
        master,slave=pty.openpty()
        fcntl.ioctl(slave,termios.TIOCSWINSZ,struct.pack('HHHH',40,160,0,0))
        client=subprocess.Popen([str(binary)],env=dict(env,TERM='xterm-256color'),stdin=slave,stdout=slave,stderr=slave)
        os.close(slave)
        # Drain the client's output like a real terminal; a full pty buffer blocks tmux's client.
        def _drain(fd=master):
            try:
                while os.read(fd,65536): pass
            except OSError: pass
        threading.Thread(target=_drain,daemon=True).start()
        for _ in range(40):
            if tm('list-clients','-F','#{client_name}'): break
            time.sleep(.1)
        assert tm('list-clients','-F','#{client_name}'), 'Workspace client did not attach'
        time.sleep(.1)
        assert tm('show-options','-v','-t','agents','status')=='off'
        assert run('tmux','list-sessions','-F','#{session_name}')=='personal'
        os.write(master,b'\x00h') # Ctrl-h from native agent -> left sidebar
        time.sleep(.2)
        assert tm('display-message','-p','-t',win,'#{@micromanager_role}')=='left'
        os.write(master,b'\x00l') # Ctrl-l -> agent
        time.sleep(.2)
        assert tm('display-message','-p','-t',win,'#{@micromanager_role}')=='agent'
        # Prefix-[ scrollback in the agent pane uses vi keys and a large history.
        assert tm('show-window-options','-g','-v','mode-keys')=='vi'
        assert tm('show-options','-g','-v','history-limit')=='50000'
        os.write(master,b'\x00[')
        time.sleep(.3)
        assert tm('display-message','-p','-t',pane,'#{pane_in_mode}|#{pane_mode}')=='1|copy-mode'
        before=tm('display-message','-p','-t',pane,'#{copy_cursor_y}')
        os.write(master,b'j')
        time.sleep(.2)
        assert tm('display-message','-p','-t',pane,'#{copy_cursor_y}')!=before,'vi j must move in copy mode'
        os.write(master,b'q')
        time.sleep(.2)
        assert tm('display-message','-p','-t',pane,'#{pane_in_mode}')=='0'
        # Mouse drag in the agent pane selects with tmux, clipped to that pane, even
        # though the agent asked for mouse events; never sends text to the clipboard here.
        assert tm('display-message','-p','-t',pane,'#{mouse_any_flag}')=='1'
        tm('set-option','-s','copy-command','cat >/dev/null')
        tm('delete-buffer') if tm('list-buffers') else None
        left,top,width=map(int,tm('display-message','-p','-t',pane,'#{pane_left} #{pane_top} #{pane_width}').split())
        x,y=left+1,top+1
        os.write(master,f'\x1b[<0;{x};{y}M'.encode())
        time.sleep(.1)
        for dx in (5,width//2,width+20):
            os.write(master,f'\x1b[<32;{x+dx};{y}M'.encode())
            time.sleep(.1)
        os.write(master,f'\x1b[<0;{x+width+20};{y}m'.encode())
        time.sleep(.4)
        copied=tm('show-buffer')
        assert copied.startswith('READY>') and len(copied)<=width and 'TASKS' not in copied and '┃' not in copied and '│' not in copied,repr(copied)
        assert tm('display-message','-p','-t',pane,'#{pane_in_mode}')=='0'
        assert not (root/'input').exists(),'Mouse events must not reach the agent as input'
        # Ctrl+click on a URL opens it via the (stubbed) background opener; Ctrl+drag no
        # longer creates stray panes; Ctrl+click on plain text opens nothing.
        tm('send-keys','-t',pane,'-l','see https://example.com/docs?q=1 ok')
        time.sleep(.3)
        line=tm('capture-pane','-p','-t',pane).splitlines()[0]
        column=line.index('https://')+6
        os.write(master,f'\x1b[<16;{left+1+column};{y}M'.encode()); os.write(master,f'\x1b[<16;{left+1+column};{y}m'.encode())
        for _ in range(30):
            if (root/'opened').exists(): break
            time.sleep(.1)
        assert (root/'opened').read_text()=='https://example.com/docs?q=1',(root/'opened').read_text()
        (root/'opened').unlink()
        # A URL wrapped by the terminal opens in full from its second row.
        tm('send-keys','-t',pane,'C-u')
        long_url='https://example.com/'+'segment/'*((width//8)+2)+'end'
        tm('send-keys','-t',pane,'-l',long_url)
        time.sleep(.3)
        os.write(master,f'\x1b[<16;{left+3};{y+1}M'.encode()); os.write(master,f'\x1b[<16;{left+3};{y+1}m'.encode())
        for _ in range(30):
            if (root/'opened').exists(): break
            time.sleep(.1)
        assert (root/'opened').read_text()==long_url,((root/'opened').read_text(),long_url)
        (root/'opened').unlink()
        panes=tm('list-panes','-t',win,'-F','#{pane_id}')
        os.write(master,f'\x1b[<16;{left+2};{y}M'.encode()); os.write(master,f'\x1b[<48;{left+5};{y}M'.encode()); os.write(master,f'\x1b[<16;{left+5};{y}m'.encode())
        time.sleep(.6)
        assert tm('list-panes','-t',win,'-F','#{pane_id}')==panes,'Ctrl+drag must not create panes'
        assert not (root/'opened').exists(),'Ctrl+click on plain text must not open anything'
        tm('send-keys','-t',pane,'C-u')
        tm('send-keys','-X','-t',pane,'cancel') if tm('display-message','-p','-t',pane,'#{pane_in_mode}')=='1' else None
        time.sleep(.2)
        os.write(master,b'\x00l') # Ctrl-l -> tasks
        time.sleep(.2)
        assert tm('display-message','-p','-t',win,'#{@micromanager_role}')=='right'
        old_width=int(tm('display-message','-p','-t',win,'#{pane_width}'))
        os.write(master,b'\x00\x08\x08') # prefix, then repeat Ctrl-h resize
        time.sleep(.3)
        new_width=int(tm('display-message','-p','-t',win,'#{pane_width}'))
        assert new_width!=old_width,(old_width,new_width)
        # Let the resize repeat window (repeat-time 2s) lapse; how Esc ends it differs by tmux version.
        time.sleep(2.1)

        agent_panel=next(line.split('|')[0] for line in tm('list-panes','-t',win,'-F','#{pane_id}|#{@micromanager_role}').splitlines() if line.endswith('|left'))
        task_panel=next(line.split('|')[0] for line in tm('list-panes','-t',win,'-F','#{pane_id}|#{@micromanager_role}').splitlines() if line.endswith('|right'))
        time.sleep(.5)
        assert tm('show-options','-g','-w','-v','pane-border-lines')=='heavy'
        assert tm('capture-pane','-p','-t',task_panel).startswith('┏'), 'Focused task frame must be thick'
        assert tm('capture-pane','-p','-t',agent_panel).startswith('┌'), 'Unfocused agent frame must be thin'
        os.write(master,b'\x00h')
        time.sleep(.15) # chords arriving in the same instant are not a human input
        os.write(master,b'\x00h')
        time.sleep(.6)
        assert tm('capture-pane','-p','-t',agent_panel).startswith('┏'), 'Focus border must follow Ctrl-h'
        assert tm('capture-pane','-p','-t',task_panel).startswith('┌'), 'Task frame must lose focus highlight'
        os.write(master,b'\x00l')
        time.sleep(.15) # chords arriving in the same instant are not a human input
        os.write(master,b'\x00l')
        time.sleep(.5)
        rendered=tm('capture-pane','-p','-t',agent_panel)
        assert 'Test agent'  in rendered and '╭' in rendered, rendered
        assert '+ New [n]' in rendered and 'n New' in rendered and 'd Delete' in rendered, rendered
        tm('send-keys','-t',agent_panel,'n')
        time.sleep(.3)
        assert 'Choose agent' in tm('capture-pane','-p','-t',agent_panel) and 'Claude Code' in tm('capture-pane','-p','-t',agent_panel)
        tm('send-keys','-t',agent_panel,'j')
        time.sleep(.2)
        assert '❯ Codex' in tm('capture-pane','-p','-t',agent_panel)
        tm('send-keys','-t',agent_panel,'k','Enter')
        time.sleep(.3)
        assert 'Choose directory' in tm('capture-pane','-p','-t',agent_panel)
        # Type a fixture path, then browse a child and return with Vim keys.
        (root/'browse-child').mkdir()
        tm('send-keys','-t',agent_panel,'p','C-u')
        tm('send-keys','-t',agent_panel,'-l',str(root))
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(.3)
        tm('send-keys','-t',agent_panel,'j','l')
        time.sleep(.3)
        assert 'Choose directory' in tm('capture-pane','-p','-t',agent_panel)
        tm('send-keys','-t',agent_panel,'h','Enter')
        time.sleep(.3)
        naming=tm('capture-pane','-p','-t',agent_panel)
        assert 'Agent name' in naming and root.name in naming,naming
        tm('send-keys','-t',agent_panel,'Escape')
        time.sleep(.3)
        assert '-- NORMAL --' in tm('capture-pane','-p','-t',agent_panel), 'Esc enters normal mode first'
        tm('send-keys','-t',agent_panel,'Escape')
        time.sleep(.3)
        assert '+ New [n]' in tm('capture-pane','-p','-t',agent_panel)
        run(str(binary),'rename',str(agent),'Renamed agent')
        assert con.execute('select name from agents').fetchone()[0]=='Renamed agent'
        task='literal $(touch SHOULD_NOT_EXIST) `echo nope`'
        run(str(binary),'task',str(agent),task)
        rejected=subprocess.run([str(binary),'stage','1'],env=env,capture_output=True)
        assert rejected.returncode!=0
        tm('select-pane','-t',task_panel)
        # Ctrl+letter chords that reach a sidebar are not its plain-letter shortcuts.
        tm('send-keys','-t',task_panel,'C-h')
        time.sleep(.3)
        assert con.execute('select collapsed from groups where agent=?',(agent,)).fetchone() in (None,(0,)), 'Ctrl-h must not collapse a group'
        tm('send-keys','-t',task_panel,'g','g','j','R')
        time.sleep(.3)
        assert 'y/n' in tm('capture-pane','-p','-t',task_panel)
        tm('send-keys','-t',task_panel,'n')
        time.sleep(.2)
        assert not (root/'input').exists()
        tm('send-keys','-t',task_panel,'r')
        time.sleep(.2)
        tm('send-keys','-t',task_panel,'y')
        time.sleep(.3)
        assert tm('display-message','-p','-t',win,'#{pane_id}')==pane
        assert con.execute('select status from agents where id=?',(agent,)).fetchone()[0]=='unknown'
        assert not (root/'input').exists(),'Unknown staging submitted the task'
        tm('send-keys','-t',pane,'C-u') # clear the staged draft in the fake terminal

        hook_env=dict(env,MICROMANAGER_AGENT_ID=str(agent))
        subprocess.run([str(binary),'hook','busy','UserPromptSubmit'],input='{}',text=True,env=hook_env,check=True)
        started=con.execute('select started from activity').fetchone()[0]
        subprocess.run([str(binary),'hook','busy','PreToolUse'],input='{"tool_name":"Bash","tool_input":{"command":"cargo test"},"tool_use_id":"call-1"}',text=True,env=hook_env,check=True)
        time.sleep(.6)
        rendered=tm('capture-pane','-p','-t',agent_panel)
        assert 'Working' in rendered and 'Bash: cargo test' in rendered, rendered
        colored=tm('capture-pane','-p','-e','-t',agent_panel)
        assert re.search(r'\x1b\[[0-9;]*(?:33|38;5;3|38;2;255;255;0)[;m]',colored), repr(colored)
        assert con.execute('select started from activity').fetchone()[0]==started
        # A message typed mid-turn is enqueued by Claude Code and fires UserPromptSubmit;
        # it joins the running turn instead of restarting the timer.
        con.execute('update activity set started=started-90 where agent=?',(agent,));con.commit()
        started=con.execute('select started from activity where agent=?',(agent,)).fetchone()[0]
        stamp=time.strftime('%Y-%m-%dT%H:%M:%S.000Z',time.gmtime())
        (root/'transcript.jsonl').write_text('{"type":"queue-operation","operation":"enqueue","timestamp":"%s","content":"also run lint"}\n'%stamp)
        queued=json.dumps({'transcript_path':str(root/'transcript.jsonl'),'prompt':'also run lint'})
        subprocess.run([str(binary),'hook','busy','UserPromptSubmit'],input=queued,text=True,env=hook_env,check=True)
        assert con.execute('select started,last_tool from activity where agent=?',(agent,)).fetchone()==(started,'Bash: cargo test')
        # Esc writes an interrupt marker to the transcript but fires no Stop hook; the
        # coordinator notices it and ends the turn (Free, timer cleared).
        stamp=time.strftime('%Y-%m-%dT%H:%M:%S.999Z',time.gmtime())
        with open(root/'transcript.jsonl','a') as transcript:
            transcript.write('{"type":"user","timestamp":"%s","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}\n'%stamp)
        for _ in range(40):
            if con.execute('select status from agents where id=?',(agent,)).fetchone()[0]=='idle': break
            time.sleep(.1)
        assert con.execute('select a.status,v.started,v.interrupted from agents a join activity v on v.agent=a.id where a.id=?',(agent,)).fetchone()==('idle',None,1)
        time.sleep(.4)
        render=tm('capture-pane','-p','-t',agent_panel); assert 'Interrupted' in render,render
        run(str(binary),'status',str(agent),'idle')
        time.sleep(.6)
        assert 'Free' in tm('capture-pane','-p','-t',agent_panel)

        run(str(binary),'stage','1')
        time.sleep(.2)
        assert not (root/'input').exists(), 'Staging submitted input!'
        tm('send-keys','-t',pane,'Enter')
        time.sleep(.2)
        assert (root/'input').read_text().strip()==task
        # Queue: q asks y/n; a confirmed task is submitted only after the turn ends.
        run(str(binary),'status',str(agent),'busy')
        run(str(binary),'task',str(agent),'Queued follow-up')
        queued_id=con.execute("select id from tasks where text='Queued follow-up'").fetchone()[0]
        tm('send-keys','-t',task_panel,'g','g','j','j','q')
        time.sleep(.4)
        prompt=tm('capture-pane','-p','-t',task_panel)
        assert 'y/n' in prompt and 'Queue' in prompt,prompt
        tm('send-keys','-t',task_panel,'n')
        time.sleep(.3)
        assert con.execute('select queued from tasks where id=?',(queued_id,)).fetchone()[0] is None
        tm('send-keys','-t',task_panel,'q')
        time.sleep(.4)
        tm('send-keys','-t',task_panel,'y')
        time.sleep(.6)
        assert con.execute('select queued from tasks where id=?',(queued_id,)).fetchone()[0] is not None
        assert '⏵1' in tm('capture-pane','-p','-t',task_panel)
        time.sleep(1.5)
        assert (root/'input').read_text().splitlines()==[task],'Queue must wait for the turn to end'
        run(str(binary),'status',str(agent),'idle')
        for _ in range(40):
            if 'Queued follow-up' in (root/'input').read_text(): break
            time.sleep(.1)
        assert (root/'input').read_text().splitlines()==[task,'Queued follow-up'],(root/'input').read_text()
        assert con.execute('select queued,done from tasks where id=?',(queued_id,)).fetchone()==(None,0)
        assert con.execute('select status from agents where id=?',(agent,)).fetchone()[0]=='busy'
        # The submitted task shows as running, and is checked off when that turn ends.
        time.sleep(.6)
        assert '▶ Queued follow-up' in tm('capture-pane','-p','-t',task_panel),tm('capture-pane','-p','-t',task_panel)
        subprocess.run([str(binary),'hook','idle','Stop'],input='{}',text=True,env=hook_env,check=True)
        assert con.execute('select done from tasks where id=?',(queued_id,)).fetchone()[0]==1
        time.sleep(.6)
        assert '[x] Queued follow-up' in tm('capture-pane','-p','-t',task_panel)
        con.execute('delete from tasks where id=?',(queued_id,));con.commit()
        run(str(binary),'status',str(agent),'idle')
        # Vim-style task editing: Esc to normal mode, cw replaces a word, Enter saves.
        run(str(binary),'task',str(agent),'fix the bug')
        edit_id=con.execute("select id from tasks where text='fix the bug'").fetchone()[0]
        tm('send-keys','-t',task_panel,'g','g','j','j','e')
        time.sleep(.4)
        assert '-- INSERT --' in tm('capture-pane','-p','-t',task_panel)
        tm('send-keys','-t',task_panel,'Escape')
        time.sleep(.2)
        for keys in ['0','w','c','w']:
            tm('send-keys','-t',task_panel,keys)
        tm('send-keys','-t',task_panel,'-l','a')
        time.sleep(.2)
        tm('send-keys','-t',task_panel,'Escape')
        time.sleep(.2)
        assert '-- NORMAL --' in tm('capture-pane','-p','-t',task_panel)
        tm('send-keys','-t',task_panel,'Enter')
        time.sleep(.4)
        assert con.execute('select text from tasks where id=?',(edit_id,)).fetchone()[0]=='fix a bug'
        con.execute('delete from tasks where id=?',(edit_id,));con.commit()
        assert con.execute('select done from tasks').fetchone()[0]==0
        tm('send-keys','-t',task_panel,'g','g','l','j','Space')
        time.sleep(.6)
        assert con.execute('select done from tasks').fetchone()[0]==1, 'j did not navigate to task'
        tm('send-keys','-t',task_panel,'g','g','j','Space')
        time.sleep(.5)
        assert con.execute('select done from tasks').fetchone()[0]==0, 'gg/j navigation failed'
        tm('send-keys','-t',task_panel,'h')
        time.sleep(.5)
        assert con.execute('select collapsed from groups where agent=?',(agent,)).fetchone()[0]==1
        tm('send-keys','-t',task_panel,'l')
        time.sleep(.5)
        assert con.execute('select collapsed from groups where agent=?',(agent,)).fetchone()[0]==0
        tm('send-keys','-t',pane,'C-d')
        time.sleep(1)
        assert con.execute('select archived from agents').fetchone()[0]==1
        assert con.execute('select count(*) from tasks').fetchone()[0]==1
        time.sleep(.6)
        left=tm('capture-pane','-p','-t',agent_panel)
        right=tm('capture-pane','-p','-t',task_panel)
        assert 'Archived (1)' in left and 'Renamed agent' not in left,left
        assert 'Archived (1)' in right and 'Renamed agent' not in right,right
        tm('send-keys','-t',agent_panel,'G','Enter')
        tm('send-keys','-t',task_panel,'G','l','j','l')
        time.sleep(.6)
        assert 'Renamed agent' in tm('capture-pane','-p','-t',agent_panel)
        assert 'literal' in tm('capture-pane','-p','-t',task_panel)
        run(str(binary),'refresh')
        time.sleep(.6)
        assert 'Renamed agent' in tm('capture-pane','-p','-t',agent_panel)
        assert 'literal' in tm('capture-pane','-p','-t',task_panel)
        run(str(binary),'new','claude',str(root),'Delete me')
        deleted,deleted_win=con.execute('select id,win from agents order by id desc limit 1').fetchone()
        run(str(binary),'task',str(deleted),'Keep this archived task')
        second_left=next(line.split('|')[0] for line in tm('list-panes','-t',deleted_win,'-F','#{pane_id}|#{@micromanager_role}').splitlines() if line.endswith('|left'))
        second_agent=con.execute('select pane from agents where id=?',(deleted,)).fetchone()[0]
        tm('select-pane','-t',second_left)
        tm('send-keys','-t',second_left,'g','g','Enter')
        time.sleep(.4)
        assert tm('display-message','-p','-t',deleted_win,'#{pane_id}')==second_agent,'Enter must activate selected session'
        tm('select-pane','-t',second_left)
        tm('send-keys','-t',second_left,'Delete')
        time.sleep(.3)
        assert 'y/n' in tm('capture-pane','-p','-t',second_left)
        tm('send-keys','-t',second_left,'y')
        time.sleep(1)
        assert con.execute('select archived from agents where id=?',(deleted,)).fetchone()[0]==1
        assert con.execute('select text from tasks where agent=?',(deleted,)).fetchone()[0]=='Keep this archived task'
        tm('select-window','-t',win)
        tm('select-pane','-t',agent_panel)
        tm('send-keys','-t',agent_panel,'G','Delete')
        time.sleep(.3)
        assert 'y/n' in tm('capture-pane','-p','-t',agent_panel)
        tm('send-keys','-t',agent_panel,'n')
        time.sleep(.3)
        assert con.execute('select count(*) from agents where id=?',(deleted,)).fetchone()[0]==1
        tm('send-keys','-t',agent_panel,'d')
        time.sleep(.3)
        tm('send-keys','-t',agent_panel,'y')
        time.sleep(.8)
        assert con.execute('select count(*) from agents where id=?',(deleted,)).fetchone()[0]==0
        assert con.execute('select count(*) from tasks where agent=?',(deleted,)).fetchone()[0]==0
        assert con.execute('select count(*) from tasks where agent=?',(agent,)).fetchone()[0]==1
        assert 'Delete me' not in tm('capture-pane','-p','-t',agent_panel)
        assert 'Delete me' not in tm('capture-pane','-p','-t',task_panel)
        assert 'literal' in tm('capture-pane','-p','-t',task_panel)
        # Import a conversation launched elsewhere: picker spans all projects, uses its cwd.
        imported_dir=root/'import-project'
        imported_dir.mkdir()
        native='87654321-4321-4321-4321-cba987654321'
        transcripts=root/'claude-config/projects/elsewhere'
        transcripts.mkdir(parents=True)
        (transcripts/f'{native}.jsonl').write_text('{"type":"user","cwd":"%s","message":{"content":"Imported fixture prompt"}}\n'%imported_dir)
        # A newer decoy sorts first; fuzzy search must narrow the list to the target.
        os.utime(transcripts/f'{native}.jsonl',(time.time()-10,time.time()-10))
        decoy_dir=root/'decoy-project'
        decoy_dir.mkdir()
        (transcripts/'11111111-2222-3333-4444-555555555555.jsonl').write_text('{"type":"user","cwd":"%s","message":{"content":"Decoy prompt"}}\n'%decoy_dir)
        tm('send-keys','-t',agent_panel,'n')
        time.sleep(.3)
        tm('send-keys','-t',agent_panel,'j','j','j','j')
        time.sleep(.2)
        menu=tm('capture-pane','-p','-t',agent_panel); assert '❯ Claude · import' in menu,menu
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(.4)
        picker=tm('capture-pane','-p','-t',agent_panel)
        assert 'Import Claude' in picker and 'import-pro' in picker and '❯ decoy' in picker,picker
        tm('send-keys','-t',agent_panel,'/')
        tm('send-keys','-t',agent_panel,'-l','imppro')
        time.sleep(.3)
        picker=tm('capture-pane','-p','-t',agent_panel)
        assert '1/2' in picker and '❯ import-pro' in picker and 'decoy' not in picker,picker
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(.3)
        assert 'may still be open' in tm('capture-pane','-p','-t',agent_panel), 'Fresh transcript must ask y/n'
        tm('send-keys','-t',agent_panel,'y')
        time.sleep(.3)
        assert 'Agent name' in tm('capture-pane','-p','-t',agent_panel)
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(1)
        row=con.execute("select a.path,r.native_id from agents a join resume_sessions r on r.agent=a.id where a.kind='claude-import'").fetchone()
        assert row==(str(imported_dir.resolve()),native),row
        # Typed custom command from the n menu: directory, command, name.
        tm('select-pane','-t',agent_panel)
        tm('send-keys','-t',agent_panel,'n')
        time.sleep(.3)
        for _ in range(5): tm('send-keys','-t',agent_panel,'j')
        time.sleep(.2)
        menu=tm('capture-pane','-p','-t',agent_panel); assert '❯ Claude · custom' in menu,menu
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(.3)
        tm('send-keys','-t',agent_panel,'p','C-u')
        tm('send-keys','-t',agent_panel,'-l',str(imported_dir))
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(.3)
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(.4)
        prompt=tm('capture-pane','-p','-t',agent_panel)
        assert 'Command' in prompt and 'claude' in prompt,prompt
        tm('send-keys','-t',agent_panel,'-l','--','--model fixture')
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(.4)
        assert 'Agent name' in tm('capture-pane','-p','-t',agent_panel)
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(1)
        typed=con.execute("select path,command from agents where kind='custom-claude'").fetchone()
        assert typed and typed[0]==str(imported_dir.resolve()) and '"--model","fixture"' in typed[1],typed
        # Left pane: J/K reorder cards (persisted), / filters cards, Enter jumps to one.
        def active_order():
            return [r[0] for r in con.execute('select id from agents where archived=0 order by coalesce(position,id),id')]
        before=active_order()
        assert len(before)>=2,before
        tm('select-window','-t',win)
        tm('select-pane','-t',agent_panel)
        tm('send-keys','-t',agent_panel,'g','g')
        time.sleep(.5)
        tm('send-keys','-t',agent_panel,'J')
        time.sleep(.6)
        assert active_order()[:2]==[before[1],before[0]],(before,active_order())
        tm('send-keys','-t',agent_panel,'K')
        time.sleep(.6)
        assert active_order()==before
        custom_id,custom_name,custom_win=con.execute("select id,name,win from agents where kind='custom-claude'").fetchone()
        other_name=con.execute("select name from agents where archived=0 and id!=?",(custom_id,)).fetchone()[0]
        tm('send-keys','-t',agent_panel,'/')
        tm('send-keys','-t',agent_panel,'-l','custom')
        time.sleep(.6)
        filtered=tm('capture-pane','-p','-t',agent_panel)
        assert '/custom' in filtered and ' 1' in filtered.splitlines()[0] and other_name[:12] not in filtered,filtered
        tm('send-keys','-t',agent_panel,'Enter')
        time.sleep(.6)
        assert tm('display-message','-p','-t','agents','#{window_id}')==custom_win
        assert '/custom' not in tm('capture-pane','-p','-t',agent_panel)
        # Auto-collapse layout: sidebars shrink to slim strips, the focused one expands,
        # the user's saved widths are untouched, and fixed mode restores them.
        def widths():
            return {r:int(w) for r,w in (l.split('|') for l in tm('list-panes','-t',win,'-F','#{@micromanager_role}|#{pane_width}').splitlines()) if r in ('left','right')}
        tm('select-window','-t',win); tm('select-pane','-t',pane); time.sleep(.3)
        saved=widths()
        run(str(binary),'layout','auto')
        time.sleep(.8)
        assert widths()=={'left':3,'right':3},widths()
        assert '●' in tm('capture-pane','-p','-t',agent_panel)
        tm('select-pane','-t',agent_panel)
        for _ in range(30):
            if widths()['left']>=32: break
            time.sleep(.1)
        assert widths()['left']>=32 and widths()['right']==3,widths()
        time.sleep(.5)
        assert 'Agents' in tm('capture-pane','-p','-t',agent_panel)
        tm('select-pane','-t',pane)
        for _ in range(30):
            if widths()['left']==3: break
            time.sleep(.1)
        assert widths()['left']==3,widths()
        time.sleep(1.2)
        run(str(binary),'layout','fixed')
        time.sleep(.5)
        assert widths()==saved,(widths(),saved)
        # Idle cost: with nothing happening, sidebars must not poll tmux; only the
        # coordinator's single snapshot per second remains.
        time.sleep(1.5)
        calls=lambda: len((root/'tmux-calls').read_text().splitlines())
        before=calls(); time.sleep(4); idle=calls()-before
        assert idle<=8,f'{idle} tmux calls in 4s while idle'
        # Ctrl-Q must detach even while focus is in the center, not only sidebars.
        tm('select-pane','-t',pane)
        os.write(master,b'\x11')
        client.wait(timeout=3)
        assert client.returncode==0
        assert tm('has-session','-t','agents')==''
        print('PASS: three-pane layout, rename, unknown refusal, literal staging without Enter, mid-turn prompts keep timer, Esc interrupt ends turn, confirmed task queue (checked off when its turn ends), vim task editing, manual completion, exit archiving, Ctrl-Space h/l pane movement, cards, j/k + gg task navigation, h/l groups, archive sections, vi copy-mode scrollback, pane-clipped mouse copy, ctrl+click background links (incl. wrapped), cross-project session import with fuzzy search, typed custom command, card search and reorder, auto-collapse sidebars, idle tmux budget, Ctrl-Q exit')
    finally:
        if client: client.terminate(); client.wait()
        if master is not None: os.close(master)
        if coordinator: coordinator.terminate(); coordinator.wait()
        subprocess.run(['tmux','-L','micromanager','kill-server'],env=env,capture_output=True)
        subprocess.run(['tmux','kill-server'],env=env,capture_output=True)
