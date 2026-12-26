/** 只读取公开结果。保留查看中的轮次和滚动位置，倒带到记录之前时恢复跟随。 */
const main = document.querySelector('main')
const select = document.getElementById('round')
const record = document.getElementById('record')
let room, rows = [], seats = [], signature, lastHeight

function element(tag, text, style = '') {
  const node = document.createElement(tag)
  node.textContent = text
  node.className = style
  return node
}

function render() {
  const row = rows.find(r => String(r.round) === select.value) ?? rows.at(-1)
  const key = JSON.stringify([room, seats, row])
  if (key === signature) return
  signature = key
  record.replaceChildren()
  if (!row) {
    record.append(element('p', '天亮后公布出局名单。投票收齐后可在这里查看每一票。'))
    return
  }
  const numbers = list => list.map(n => n + '号').join('、')
  record.append(element('p', '第 ' + row.round + ' 天 · ' + (row.deaths.length ? numbers(row.deaths) + '出局' : '平安夜')))
  function heartbreak(seat) {
    if (seat && row.heartbreak?.[0] === seat) {
      record.append(element('p', row.heartbreak[1] + '号殉情出局', 'bond'))
    }
  }
  function shots(entries) {
    for (const [actor, target] of entries) {
      record.append(element('p', actor + '号' + (target ? '开枪，' + target + '号出局' : '放弃开枪'), 'result'))
      heartbreak(target)
    }
  }
  function exits(notes) {
    for (const note of notes) {
      if (note.kind === 'badge') {
        record.append(element('p', note.seat + '号' + (note.to ? '将警徽交给' + note.to + '号' : '撕毁警徽'), 'result'))
      } else if (note.kind === 'words') {
        record.append(element('p', note.seat + '号' + (note.text ? '遗言　' + note.text : '跳过遗言'), 'words'))
      }
    }
  }
  function tally(ballots, title, sheriff) {
    const groups = new Map()
    ballots.forEach((target, i) => {
      if (target === null) return
      if (!groups.has(target)) groups.set(target, [])
      groups.get(target).push(seats[i])
    })
    record.append(element('h3', title + ' · 目标 ← 投票人'))
    const weight = voters => voters.length + (voters.includes(sheriff) ? 0.5 : 0)
    const sorted = [...groups].sort(([a, x], [b, y]) => Number(!a) - Number(!b) || weight(y) - weight(x) || a - b)
    for (const [target, voters] of sorted) {
      const line = element('div', '', 'vote')
      const list = element('span', '', 'voters')
      for (const voter of voters) {
        const badge = voter === sheriff
        list.append(element('span', voter + '号' + (badge ? '警' : ''), badge ? 'sheriff' : ''))
      }
      line.append(element('b', target ? target + '号' : '弃票'), list, element('strong', target ? weight(voters) + '票' : voters.length + '人'))
      record.append(line)
    }
  }
  shots(row.shots.slice(0, row.dawn_shots))
  exits(row.morning)
  const election = row.election
  if (election) {
    record.append(element('h3', '警长竞选'))
    record.append(element('p', election.nominees.length ? '上警　' + numbers(election.nominees) : '无人上警'))
    if (election.withdrawn.length) record.append(element('p', '退水　' + numbers(election.withdrawn)))
    election.votes.forEach((ballots, i) => tally(ballots, i ? '竞选加赛' : '警长票'))
    if (election.closed) record.append(element('p', election.elected ? election.elected + '号当选警长' : '竞选结束，无警长', 'result'))
  }
  if (row.duel) {
    const { knight, target, hit, notes } = row.duel
    record.append(element('h3', '骑士决斗'))
    record.append(element('p', knight + '号挑战' + target + '号，' +
      (hit ? '命中狼牌，' + target + '号出局，当天结束' : '目标非狼，' + knight + '号出局'), 'result'))
    heartbreak(hit ? target : knight)
    exits(notes)
  }
  row.votes.forEach((ballots, i) => tally(ballots, i ? '第 ' + i + ' 轮 PK' : '放逐票', row.voting_sheriff))
  if (row.taken) {
    record.append(element('p', row.exploded + '号白狼王自爆，带走' + row.taken + '号，当天结束', 'result'))
    heartbreak(row.taken)
  } else if (row.exploded) {
    record.append(element('p', row.exploded + '号狼人自爆，当天结束', 'result'))
  }
  heartbreak(row.exploded)
  if (row.exiled) {
    record.append(element('p', row.exiled + '号被放逐', 'result'))
    heartbreak(row.exiled)
    shots(row.shots.slice(row.dawn_shots))
  }
  if (row.revealed) record.append(element('p', row.revealed + '号白痴翻牌，保留发言权，失去投票权。', 'result'))
  if (row.peaceful_day) record.append(element('p', '当天无人被放逐。', 'result'))
  exits(row.evening)
}
select.addEventListener('change', render)

function sync(view) {
  const state = view.public_state
  if (room !== view.room_id) select.value = ''
  room = view.room_id
  rows = state.journal ?? []
  seats = view.players.map(p => p.seat_no)
  const rounds = rows.map(r => String(r.round))
  if (rounds.join() !== select.dataset.rounds) {
    const chosen = select.value
    select.replaceChildren(new Option('跟随最新', ''), ...rounds.map(n => new Option('第 ' + n + ' 天', n)))
    select.value = rounds.includes(chosen) ? chosen : ''
    select.dataset.rounds = rounds.join()
  }
  const rules = state.rules
  const labels = [
    rules.sheriff ? '竞选警长' : '无警长',
    rules.wolf_explode ? '可自爆' : '禁自爆',
    { standard: '首夜及放逐遗言', all: '全遗言', off: '无遗言' }[rules.last_words],
    rules.victory_mode === 'eliminate_all' ? '屠城' : '屠边',
    rules.allow_wolf_empty_kill ? '可空刀' : '禁空刀',
    rules.witch_allow_self_save ? '可自救' : '禁自救',
    rules.witch_allow_double_potion ? '可同夜双药' : '每夜一药',
    '至多 ' + rules.max_pk_rounds + ' 轮 PK'
  ]
  if (rules.cupid_mode === 'free') labels.unshift('自由牵线')
  if (rules.cupid_mode === 'mixed') labels.unshift('必成人狼恋')
  const seat = id => view.players.find(player => player.actor_id === id)?.seat_no
  const bond = document.getElementById('bond')
  const pair = state.revealed_lovers
  const ending = pair ? pair.map(id => seat(id) + '号').join(' ♥ ') +
    (state.revealed_teams[pair[0]] === 'lovers' ? ' · 人狼恋' : ' · 同阵营情侣') + '　' + state.victory.summary : ''
  if (bond.textContent !== ending) bond.textContent = ending
  const badge = document.getElementById('badge')
  let status = ''
  if (state.sheriff_id) {
    status = '警长 ' + seat(state.sheriff_id) + '号 · ' +
      (state.alive_ids.includes(state.sheriff_id) ? '放逐票权 1.5' : '已出局')
  } else if (state.sheriff_candidates) {
    status = (state.sheriff_runoff ? '竞选加赛　' : '候选人　') + state.sheriff_candidates.map(id => seat(id) + '号').join('、')
  } else if (view.phase === 'sheriff_signup') {
    status = '上警报名中，收齐后公布名单'
  } else if (rules.sheriff && state.last_dawn) {
    status = '当前无警长'
  }
  if (badge.textContent !== status) badge.textContent = status
  const alive = document.getElementById('alive')
  const count = '存活 ' + state.alive_ids.length + ' / ' + seats.length
  if (alive.textContent !== count) alive.textContent = count
  for (const [id, parts] of Object.entries({ lineup: state.lineup.split(' · '), rules: labels })) {
    const node = document.getElementById(id)
    if (node.dataset.value !== parts.join()) {
      node.dataset.value = parts.join()
      node.replaceChildren(...parts.map(text => element('span', text)))
    }
  }
  render()
}

function resize() {
  if (document.documentElement.hasAttribute('data-allocated')) return
  const height = Math.ceil(main.getBoundingClientRect().height)
  if (height > 0 && height !== lastHeight) {
    lastHeight = height
    parent.postMessage({ type: 'resize', height }, '*')
  }
}
window.addEventListener('message', ({ source, data }) => {
  if (source !== parent || !data) return
  if (data.type === 'layout_mode') {
    document.documentElement.toggleAttribute('data-allocated', data.height === 'allocated')
    lastHeight = 0
  } else if (data.type === 'view_sync' && data.view) {
    sync(data.view)
  }
  requestAnimationFrame(resize)
})
new ResizeObserver(resize).observe(main)
parent.postMessage({ type: 'ready' }, '*')
