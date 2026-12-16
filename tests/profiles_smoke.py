"""Verify launch profiles, including a shell wrapper profile, with isolated fake executables."""
import fcntl, json, os, pathlib, pty, sqlite3, struct, subprocess, tempfile, termios, threading, time
binary=pathlib.Path(__file__).resolve().parents[1]/'target/debug/micromanager'
with tempfile.TemporaryDirectory(prefix='adp-',dir='/tmp') as name:
    root=pathlib.Path(name)
    for directory in ['home/project','bin','socket','config/micromanager']:
        (root/directory).mkdir(parents=True,exist_ok=True)
    (root/'socket').chmod(0o700)
    fake=root/'bin/claude'
    fake.write_text('#!/bin/sh\nprintf "%s\\n" "$@" > "$ARG_LOG"\nprintf "%s" "$FOO_FIXTURE" > "$ARG_LOG.env"\nprintf "READY> "\nwhile IFS= read -r line; do printf "READY> "; done\n')
    fake.chmod(0o755)
    (root/'bin/codex').write_text(fake.read_text())
    (root/'bin/codex').chmod(0o755)
    # A wrapper profile: a shell command that forwards Micromanager's hooks and resume
    # UUID to Claude, with a fixed project directory.
    wrapper=['sh','-c','exec claude --model fixture-model --settings "$MICROMANAGER_SETTINGS" ${MICROMANAGER_RESUME_ID:+--resume "$MICROMANAGER_RESUME_ID"}']
    profiles={'wrapper':{'label':'Wrapper','backend':'claude','command':wrapper,'directory':str(root/'home/project')},
              'wrapper-resume':{'label':'Wrapper · resume','backend':'claude','command':wrapper,'directory':str(root/'home/project'),'resume':True},
              'custom':{'label':'Custom Claude','backend':'claude','command':['claude','--effort','high']},'codex-fixture':{'label':'Codex fixture','backend':'codex','command':['codex']}}
    (root/'config/micromanager/profiles.json').write_text(json.dumps(profiles))
    env=dict(os.environ,SHELL='/bin/bash',HOME=str(root/'home'),ZDOTDIR=str(root/'home'),TMUX_TMPDIR=str(root/'socket'),XDG_DATA_HOME=str(root/'data'),XDG_CONFIG_HOME=str(root/'config'),PATH=str(root/'bin')+':'+os.environ['PATH'],ARG_LOG=str(root/'args'),CODEX_HOME=str(root/'codex'))
    env.pop('TMUX',None)
    def run(*args):return subprocess.check_output(args,env=env,text=True).strip()
    def tm(*args):return run('tmux','-L','micromanager',*args)
    try:
        tm('-f','/dev/null','new-session','-d','-s','agents','-x','160','-y','40')
        tm('set-option','-t','agents','@micromanager','1')
        run(str(binary),'navigation')
        # Sidebars idle while nobody is attached, so attach a client like a real terminal.
        master,slave=pty.openpty()
        fcntl.ioctl(slave,termios.TIOCSWINSZ,struct.pack('HHHH',40,160,0,0))
        client=subprocess.Popen(['tmux','-L','micromanager','attach-session','-t','agents'],env=dict(env,TERM='xterm-256color'),stdin=slave,stdout=slave,stderr=slave)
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
        run(str(binary),'new','wrapper',str(root),'Wrapper fixture')
        for _ in range(30):
            if (root/'args').exists():break
            time.sleep(.1)
        arguments=(root/'args').read_text().splitlines()
        assert '--settings' in arguments and '--model' in arguments and 'fixture-model' in arguments,arguments
        settings=json.loads(arguments[arguments.index('--settings')+1])
        assert 'UserPromptSubmit' in settings['hooks']
        con=sqlite3.connect(root/'data/micromanager/state.db')
        assert con.execute('select path from agents').fetchone()[0]==str((root/'home/project').resolve())
        (root/'args').unlink()
        run(str(binary),'new','custom',str(root),'Custom fixture')
        for _ in range(30):
            if (root/'args').exists():break
            time.sleep(.1)
        arguments=(root/'args').read_text().splitlines()
        assert '--settings' in arguments and '--effort' in arguments and 'high' in arguments
        (root/'args').unlink()
        run(str(binary),'new','codex-fixture',str(root),'Codex fixture')
        for _ in range(30):
            if (root/'args').exists():break
            time.sleep(.1)
        assert '--no-daemon' in (root/'args').read_text().splitlines()
        # Codex hooks call a stable shim, so rebuilding/moving the binary keeps hook trust.
        hooks=json.loads((root/'codex/hooks.json').read_text())
        shim=root/'data/micromanager/codex-hook'
        assert hooks['hooks']['Stop'][0]['hooks'][0]['command']=="'%s' idle Stop"%shim,hooks
        assert str(binary.resolve()) in shim.read_text()
        before=(root/'codex/hooks.json').read_bytes()
        hook_agent=con.execute("select id from agents where kind='codex-fixture'").fetchone()[0]
        subprocess.run([str(shim),'busy','UserPromptSubmit'],input='{}',text=True,env=dict(env,MICROMANAGER_AGENT_ID=str(hook_agent)),check=True)
        assert con.execute('select status from agents where id=?',(hook_agent,)).fetchone()[0]=='busy'
        run(str(binary),'status',str(hook_agent),'unknown')
        codex_id,codex_window=con.execute("select id,win from agents where kind='codex-fixture'").fetchone()
        run(str(binary),'status',str(codex_id),'busy')
        panels=tm('list-panes','-t',codex_window,'-F','#{pane_id}|#{@micromanager_role}').splitlines()
        left=next(line.split('|')[0] for line in panels if line.endswith('|left'))
        # Hidden sidebars idle; switching to the window wakes them promptly.
        tm('select-window','-t',codex_window)
        time.sleep(.8)
        render=tm('capture-pane','-p','-t',left)
        assert 'Working' in render and 'codex-fixture' in render,render
        assert 'claude [' not in render and '[unknown]' not in render,render
        native='12345678-1234-1234-1234-123456789abc'
        bad=subprocess.run([str(binary),'new','claude-import',str(root),'No UUID'],env=env,capture_output=True,text=True)
        assert bad.returncode!=0 and 'session UUID' in bad.stderr,bad
        for profile,flag in [('claude-resume','--resume'),('claude-import','--resume'),('claude-continue','--continue'),('wrapper-resume','--resume')]:
            (root/'args').unlink()
            extra=[native] if flag=='--resume' else []
            run(str(binary),'new',profile,str(root),'Saved conversation',*extra)
            for _ in range(30):
                if (root/'args').exists():break
                time.sleep(.1)
            arguments=(root/'args').read_text().splitlines()
            assert flag in arguments and '--settings' in arguments,(profile,arguments)
            if flag=='--resume': assert arguments[arguments.index('--resume')+1]==native,(profile,arguments)
            row=con.execute('select id,pane from agents where kind=? order by id desc limit 1',(profile,)).fetchone()
            run(str(binary),'task',str(row[0]),'Resume follow-up')
            assert con.execute('select text from tasks where agent=?',(row[0],)).fetchone()[0]=='Resume follow-up'
        # An ordinary archived Claude profile must restore the exact recorded native ID.
        old,old_pane=con.execute("select id,pane from agents where kind='custom'").fetchone()
        callback_env=dict(env,MICROMANAGER_AGENT_ID=str(old))
        subprocess.run([str(binary),'hook','idle','SessionStart'],input=json.dumps({'session_id':native}),text=True,env=callback_env,check=True)
        run(str(binary),'task',str(old),'Archived follow-up')
        tm('kill-pane','-t',old_pane)
        con.execute("update agents set archived=1,status='exited' where id=?",(old,));con.commit()
        (root/'args').unlink()
        run(str(binary),'restore',str(old))
        for _ in range(30):
            if (root/'args').exists():break
            time.sleep(.1)
        args=(root/'args').read_text().splitlines()
        assert args[args.index('--resume')+1]==native,args
        assert '--settings' in args and '--effort' in args
        restored=con.execute("select id from agents where kind='custom'").fetchone()[0]
        assert con.execute('select text from tasks where agent=?',(restored,)).fetchone()[0]=='Archived follow-up'
        # Manually entered commands run as argv (no shell), keep hooks, and restore exactly.
        def launched(*command):
            if (root/'args').exists(): (root/'args').unlink()
            run(str(binary),'run',*command)
            for _ in range(30):
                if (root/'args').exists():break
                time.sleep(.1)
            return (root/'args').read_text().splitlines()
        args=launched('claude',str(root),'Typed command',"FOO_FIXTURE=hello claude --model 'opus 4' --continue")
        assert args[:3]==['--model','opus 4','--continue'] and '--settings' in args,args
        assert (root/'args.env').read_text()=='hello'
        typed_id,typed_pane,stored=con.execute("select id,pane,command from agents where kind='custom-claude'").fetchone()
        assert json.loads(stored)=={'env':[['FOO_FIXTURE','hello']],'argv':['claude','--model','opus 4','--continue']},stored
        for bad in ['claude && echo hi','claude $(id)','missing-program-xyz']:
            failed=subprocess.run([str(binary),'run','claude',str(root),'Bad',bad],env=env,capture_output=True,text=True)
            assert failed.returncode!=0 and ('not supported' in failed.stderr or 'not found' in failed.stderr),(bad,failed.stderr)
        subprocess.run([str(binary),'hook','idle','SessionStart'],input=json.dumps({'session_id':native}),text=True,env=dict(env,MICROMANAGER_AGENT_ID=str(typed_id)),check=True)
        tm('kill-pane','-t',typed_pane)
        con.execute("update agents set archived=1,status='exited' where id=?",(typed_id,));con.commit()
        (root/'args').unlink()
        run(str(binary),'restore',str(typed_id))
        for _ in range(30):
            if (root/'args').exists():break
            time.sleep(.1)
        args=(root/'args').read_text().splitlines()
        assert '--continue' not in args and args[args.index('--resume')+1]==native and args[:2]==['--model','opus 4'],args
        assert (root/'args.env').read_text()=='hello'
        assert con.execute("select count(*) from agents where kind='custom-claude' and archived=0").fetchone()[0]==1
        args=launched('codex',str(root),'Typed codex','codex --model=o3')
        assert args==['--model=o3','--no-daemon'],args
        assert (root/'codex/hooks.json').read_bytes()==before,'Relaunch must not change trusted Codex hooks'
        assert 'up to date' in run(str(binary),'codex-hooks')
        # Pre-rename workspace: a live server on the legacy socket with @agentdesk tags and
        # data in .../agentdesk keeps working, is tagged with new names, and its data
        # directory moves (leaving a symlink) only once no workspace is running.
        (root/'socket2').mkdir(mode=0o700)
        legacy_env=dict(env,TMUX_TMPDIR=str(root/'socket2'),XDG_DATA_HOME=str(root/'data2'),XDG_CONFIG_HOME=str(root/'config2'))
        (root/'data2/agentdesk').mkdir(parents=True)
        legacy_db=sqlite3.connect(root/'data2/agentdesk/state.db'); con.backup(legacy_db); legacy_db.close()
        def legacy_tm(socket,*args,check=True):
            return subprocess.run(['tmux','-L',socket,*args],env=legacy_env,text=True,capture_output=True,check=check).stdout.strip()
        legacy_tm('agentdesk','-f','/dev/null','new-session','-d','-s','agents','-x','100','-y','30','sleep 600')
        legacy_tm('agentdesk','set-option','-t','agents','@agentdesk','1')
        legacy_tm('agentdesk','set-option','-p','-t','agents:0.0','@agentdesk_role','left')
        legacy_tm('agentdesk','set-option','-w','-t','agents:0','@agentdesk_agent','7')
        subprocess.run([str(binary),'navigation'],env=legacy_env,check=True)
        assert legacy_tm('agentdesk','show-options','-v','-t','agents','key-table')=='micromanager'
        assert legacy_tm('agentdesk','show-options','-p','-v','-t','agents:0.0','@micromanager_role')=='left'
        assert legacy_tm('agentdesk','show-options','-w','-v','-t','agents:0','@micromanager_agent')=='7'
        assert subprocess.run(['tmux','-L','micromanager','has-session'],env=legacy_env,capture_output=True).returncode!=0,'must reuse the live legacy server'
        subprocess.run([str(binary)],env=legacy_env,stdin=subprocess.DEVNULL,capture_output=True,timeout=10)
        assert (root/'data2/agentdesk').is_dir() and not (root/'data2/agentdesk').is_symlink(),'data must not move while a workspace runs'
        legacy_tm('agentdesk','kill-server')
        subprocess.run([str(binary)],env=legacy_env,stdin=subprocess.DEVNULL,capture_output=True,timeout=10)
        legacy_tm('micromanager','kill-server',check=False)
        assert (root/'data2/agentdesk').is_symlink() and (root/'data2/micromanager/state.db').exists()
        assert sqlite3.connect(root/'data2/micromanager/state.db').execute('select count(*) from agents').fetchone()[0]>0
        print('PASS: typed custom commands (argv, env, shell refusal, hooks, exact restore, codex); legacy agentdesk workspace migration; stable Codex hook shim;')
        print('PASS: exact UUID resume and archived restore; isolated Codex launch and mixed-agent card rendering; wrapper profile with fixed project and resume UUID, wrapper flags, status hooks, custom launch profile')
    finally:
        subprocess.run(['tmux','-L','micromanager','kill-server'],env=env,capture_output=True)
        # The legacy-migration check runs servers in a second socket directory; stop them
        # and give their coordinators (1s tick) time to exit before the temp dir is removed.
        if (root/'socket2').exists():
            for socket in ['micromanager','agentdesk']:
                subprocess.run(['tmux','-L',socket,'kill-server'],env=dict(env,TMUX_TMPDIR=str(root/'socket2')),capture_output=True)
        time.sleep(1.5)
