import { useState } from 'react';
import { SavedConnection, COLORS } from '../types';
import { call } from '../api';

declare global {
  interface Window {
    WorkTools: {
      toast: { success(m: string): void; error(m: string): void; info(m: string): void; warning(m: string): void };
    };
  }
  var WorkTools: Window['WorkTools'];
}

export interface QuickConnectParams {
  host: string;
  port: number;
  db: number;
  password: string;
  ssh: {
    host: string;
    port: number;
    username: string;
    auth: { type: 'password'; password_obfuscated: string };
    timeout_secs: number;
  } | null;
}

interface Props {
  savedConns: SavedConnection[];
  onConnect: (id: string, password?: string) => void;
  onQuickConnect: (params: QuickConnectParams) => Promise<void>;
  onManage: () => void;
}

export function ConnectView({ savedConns, onConnect, onQuickConnect, onManage }: Props) {
  const [quick, setQuick] = useState({
    host: '127.0.0.1', port: 6379, db: 0, password: '',
    sshEnabled: false, sshHost: '127.0.0.1', sshPort: 22, sshUser: 'root', sshPassword: '',
  });
  const [connecting, setConnecting] = useState(false);

  const handleQuickConnect = async () => {
    setConnecting(true);
    try {
      await onQuickConnect({
        host: quick.host,
        port: quick.port,
        db: quick.db,
        password: quick.password,
        ssh: quick.sshEnabled ? {
          host: quick.sshHost,
          port: quick.sshPort,
          username: quick.sshUser,
          auth: { type: 'password', password_obfuscated: quick.sshPassword },
          timeout_secs: 10,
        } : null,
      });
    } catch (e) {
      WorkTools.toast.error(`连接失败: ${e}`);
    }
    setConnecting(false);
  };

  return (
    <div className="connect-view">
      <div className="connect-header">
        <h3>Redis 连接</h3>
        <button onClick={onManage}>管理连接</button>
      </div>

      <div className="connect-split">
        <div className="connect-panel">
          <div className="panel-title">已保存的连接</div>
          <div className="saved-connections">
            {savedConns.length === 0 ? (
              <div className="list-status">暂无已保存的连接</div>
            ) : savedConns.map((c, i) => (
              <div key={c.id} className="saved-conn-item">
                <div
                  className="saved-conn-main"
                  onClick={() => onConnect(c.id)}
                  title={`连接 ${c.name}`}
                  role="button"
                  tabIndex={0}
                  onKeyDown={e => (e.key === 'Enter' || e.key === ' ') && onConnect(c.id)}
                >
                  <div className="conn-left">
                    <span className="conn-color-dot" style={{ background: c.color || COLORS[i % COLORS.length] }} />
                    <div>
                      <div className="conn-name">{c.name}</div>
                      <div className="conn-info">{c.host}:{c.port} db{c.db}</div>
                    </div>
                  </div>
                  <div className="conn-tags">
                    {c.has_ssh && <span className="conn-badge">SSH</span>}
                    {c.has_cluster && <span className="conn-badge">Cluster</span>}
                  </div>
                </div>
                <button
                  className="conn-connect-btn"
                  onClick={() => onConnect(c.id)}
                  title={`连接 ${c.name}`}
                >
                  连接
                </button>
              </div>
            ))}
          </div>
        </div>

        <div className="connect-panel">
          <div className="panel-title">快速连接</div>
          <div className="quick-connect-form">
            <div className="form-group">
              <label>Host</label>
              <input value={quick.host} onChange={e => setQuick(p => ({ ...p, host: e.target.value }))}
                onKeyDown={e => e.key === 'Enter' && handleQuickConnect()} />
            </div>
            <div className="form-row">
              <div className="form-group flex-3">
                <label>Port</label>
                <input type="number" value={quick.port} onChange={e => setQuick(p => ({ ...p, port: Number(e.target.value) }))} />
              </div>
              <div className="form-group flex-1">
                <label>DB</label>
                <input type="number" value={quick.db} onChange={e => setQuick(p => ({ ...p, db: Number(e.target.value) }))} />
              </div>
            </div>
            <div className="form-group">
              <label>密码</label>
              <input type="password" value={quick.password} onChange={e => setQuick(p => ({ ...p, password: e.target.value }))}
                placeholder="可选" onKeyDown={e => e.key === 'Enter' && handleQuickConnect()} />
            </div>

            <label className="ssh-toggle">
              <input type="checkbox" checked={quick.sshEnabled}
                onChange={e => setQuick(p => ({ ...p, sshEnabled: e.target.checked }))} />
              <span>SSH 隧道</span>
            </label>

            {quick.sshEnabled && (
              <div className="ssh-fields">
                <div className="form-row">
                  <div className="form-group flex-3">
                    <label>SSH Host</label>
                    <input value={quick.sshHost} onChange={e => setQuick(p => ({ ...p, sshHost: e.target.value }))} />
                  </div>
                  <div className="form-group flex-1">
                    <label>SSH Port</label>
                    <input type="number" value={quick.sshPort} onChange={e => setQuick(p => ({ ...p, sshPort: Number(e.target.value) }))} />
                  </div>
                </div>
                <div className="form-row">
                  <div className="form-group flex-1">
                    <label>用户名</label>
                    <input value={quick.sshUser} onChange={e => setQuick(p => ({ ...p, sshUser: e.target.value }))} />
                  </div>
                  <div className="form-group flex-1">
                    <label>SSH 密码</label>
                    <input type="password" value={quick.sshPassword} onChange={e => setQuick(p => ({ ...p, sshPassword: e.target.value }))}
                      placeholder="可选" />
                  </div>
                </div>
              </div>
            )}

            <button className="btn-primary" onClick={handleQuickConnect} disabled={connecting}>
              {connecting ? '连接中…' : '连接'}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
