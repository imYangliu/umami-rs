import { lazy, Suspense, useEffect } from 'react';
import { App } from '@/app/(main)/App';
import { AdminLayout } from '@/app/(main)/admin/AdminLayout';
import { SettingsLayout } from '@/app/(main)/settings/SettingsLayout';
import { WebsiteLayout } from '@/app/(main)/websites/[websiteId]/WebsiteLayout';
import RootPage from '@/app/page';
import { ShareProvider } from '@/app/share/ShareProvider';
import { SharePage } from '@/app/share/[slug]/[[...path]]/SharePage';
import { LoginPage, LoginPageWrapper } from '@/app/login/LoginPage';
import { LoginTwoFactorPage } from '@/app/login/two-factor/LoginTwoFactorPage';
import { LogoutPage } from '@/app/logout/LogoutPage';
import { SSOPage } from '@/app/sso/SSOPage';
import { usePathname, useRouter } from './shims/next-navigation';
import { Loading } from '@umami/react-zen';

const WebsitesPage = lazy(() =>
  import('@/app/(main)/websites/WebsitesPage').then(m => ({ default: m.WebsitesPage })),
);
const WebsitePage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/WebsitePage').then(m => ({ default: m.WebsitePage })),
);
const RealtimePage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/realtime/RealtimePage').then(m => ({
    default: m.RealtimePage,
  })),
);
const EventsPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/events/EventsPage').then(m => ({
    default: m.EventsPage,
  })),
);
const SessionsPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/sessions/SessionsPage').then(m => ({
    default: m.SessionsPage,
  })),
);
const SessionProfile = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/sessions/SessionProfile').then(m => ({
    default: m.SessionProfile,
  })),
);
const ReplaysPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/replays/ReplaysPage').then(m => ({
    default: m.ReplaysPage,
  })),
);
const ReplayPlayback = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/replays/[replayId]/ReplayPlayback').then(m => ({
    default: m.ReplayPlayback,
  })),
);
const ErrorsPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/errors/ErrorsPage').then(m => ({
    default: m.ErrorsPage,
  })),
);
const ErrorIssuePage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/errors/[issueId]/ErrorIssuePage').then(m => ({
    default: m.ErrorIssuePage,
  })),
);
const ComparePage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/compare/ComparePage').then(m => ({
    default: m.ComparePage,
  })),
);
const SegmentsPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/segments/SegmentsPage').then(m => ({
    default: m.SegmentsPage,
  })),
);
const CohortsPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/cohorts/CohortsPage').then(m => ({
    default: m.CohortsPage,
  })),
);
const WebsiteInlineSettingsPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/settings/SettingsPage').then(m => ({
    default: m.SettingsPage,
  })),
);
const AttributionPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/attribution/AttributionPage').then(m => ({
    default: m.AttributionPage,
  })),
);
const BreakdownPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/breakdown/BreakdownPage').then(m => ({
    default: m.BreakdownPage,
  })),
);
const FunnelsPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/funnels/FunnelsPage').then(m => ({
    default: m.FunnelsPage,
  })),
);
const GoalsPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/goals/GoalsPage').then(m => ({
    default: m.GoalsPage,
  })),
);
const HeatmapsPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/heatmaps/HeatmapsPage').then(m => ({
    default: m.HeatmapsPage,
  })),
);
const JourneysPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/journeys/JourneysPage').then(m => ({
    default: m.JourneysPage,
  })),
);
const PerformancePage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/performance/PerformancePage').then(m => ({
    default: m.PerformancePage,
  })),
);
const RetentionPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/retention/RetentionPage').then(m => ({
    default: m.RetentionPage,
  })),
);
const RevenuePage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/revenue/RevenuePage').then(m => ({
    default: m.RevenuePage,
  })),
);
const UTMPage = lazy(() =>
  import('@/app/(main)/websites/[websiteId]/(reports)/utm/UTMPage').then(m => ({
    default: m.UTMPage,
  })),
);
const DashboardViewPage = lazy(() =>
  import('@/app/(main)/dashboard/DashboardViewPage').then(m => ({ default: m.DashboardViewPage })),
);
const DashboardEditPage = lazy(() =>
  import('@/app/(main)/dashboard/DashboardEditPage').then(m => ({ default: m.DashboardEditPage })),
);
const TestConsolePage = lazy(() =>
  import('@/app/(main)/console/[websiteId]/TestConsolePage').then(m => ({
    default: m.TestConsolePage,
  })),
);
const LinksPage = lazy(() =>
  import('@/app/(main)/links/LinksPage').then(m => ({ default: m.LinksPage })),
);
const LinkPage = lazy(() =>
  import('@/app/(main)/links/[linkId]/LinkPage').then(m => ({ default: m.LinkPage })),
);
const LinkEditPage = lazy(() =>
  import('@/app/(main)/links/[linkId]/edit/LinkEditPage').then(m => ({ default: m.LinkEditPage })),
);
const PixelsPage = lazy(() =>
  import('@/app/(main)/pixels/PixelsPage').then(m => ({ default: m.PixelsPage })),
);
const PixelPage = lazy(() =>
  import('@/app/(main)/pixels/[pixelId]/PixelPage').then(m => ({ default: m.PixelPage })),
);
const PixelEditPage = lazy(() =>
  import('@/app/(main)/pixels/[pixelId]/edit/PixelEditPage').then(m => ({
    default: m.PixelEditPage,
  })),
);
const BoardsPage = lazy(() =>
  import('@/app/(main)/boards/BoardsPage').then(m => ({ default: m.BoardsPage })),
);
const BoardViewPage = lazy(() =>
  import('@/app/(main)/boards/[boardId]/BoardViewPage').then(m => ({ default: m.BoardViewPage })),
);
const BoardEditPage = lazy(() =>
  import('@/app/(main)/boards/[boardId]/edit/BoardEditPage').then(m => ({
    default: m.BoardEditPage,
  })),
);
const BoardDesignPage = lazy(() =>
  import('@/app/(main)/boards/[boardId]/BoardEditPage').then(m => ({
    default: m.BoardDesignPage,
  })),
);
const TeamsPage = lazy(() =>
  import('@/app/(main)/teams/TeamsPage').then(m => ({ default: m.TeamsPage })),
);
const PreferencesPage = lazy(() =>
  import('@/app/(main)/settings/preferences/PreferencesPage').then(m => ({
    default: m.PreferencesPage,
  })),
);
const ProfilePage = lazy(() =>
  import('@/app/(main)/settings/profile/ProfilePage').then(m => ({ default: m.ProfilePage })),
);
const UserSecurityPage = lazy(() =>
  import('@/app/(main)/settings/security/UserSecurityPage').then(m => ({
    default: m.UserSecurityPage,
  })),
);
const ApiKeysPage = lazy(() =>
  import('@/app/(main)/settings/api-keys/ApiKeysPage').then(m => ({ default: m.ApiKeysPage })),
);
const TeamsSettingsPage = lazy(() =>
  import('@/app/(main)/settings/teams/TeamsSettingsPage').then(m => ({
    default: m.TeamsSettingsPage,
  })),
);
const TeamSettingsPage = lazy(() =>
  import('@/app/(main)/settings/teams/[teamId]/TeamSettingsPage').then(m => ({
    default: m.TeamSettingsPage,
  })),
);
const WebsiteSettingsPage = lazy(() =>
  import('@/app/(main)/settings/websites/[websiteId]/WebsiteSettingsPage').then(m => ({
    default: m.WebsiteSettingsPage,
  })),
);
const AdminUsersPage = lazy(() =>
  import('@/app/(main)/admin/users/UsersPage').then(m => ({ default: m.UsersPage })),
);
const AdminUserPage = lazy(() =>
  import('@/app/(main)/admin/users/[userId]/UserPage').then(m => ({ default: m.UserPage })),
);
const AdminTeamsPage = lazy(() =>
  import('@/app/(main)/admin/teams/AdminTeamsPage').then(m => ({ default: m.AdminTeamsPage })),
);
const AdminTeamPage = lazy(() =>
  import('@/app/(main)/admin/teams/[teamId]/AdminTeamPage').then(m => ({
    default: m.AdminTeamPage,
  })),
);
const AdminWebsitesPage = lazy(() =>
  import('@/app/(main)/admin/websites/AdminWebsitesPage').then(m => ({
    default: m.AdminWebsitesPage,
  })),
);
const AdminSecurityPage = lazy(() =>
  import('@/app/(main)/admin/security/AdminSecurityPage').then(m => ({
    default: m.AdminSecurityPage,
  })),
);

function Redirect({ to }: { to: string }) {
  const router = useRouter();
  useEffect(() => {
    router.replace(to);
  }, [router, to]);
  return null;
}

function matchMainRoute(innerPath: string) {
  let m: RegExpMatchArray | null;

  if (innerPath === '/dashboard') return <DashboardViewPage />;
  if (innerPath === '/dashboard/edit') return <DashboardEditPage />;
  if (innerPath === '/websites') return <WebsitesPage />;
  if (innerPath === '/teams') return <TeamsPage />;

  if ((m = innerPath.match(/^\/console\/([^/]+)$/))) {
    return <TestConsolePage websiteId={m[1]} />;
  }

  // Websites sub-routes
  if ((m = innerPath.match(/^\/websites\/([^/]+)(?:\/(.*))?$/))) {
    const websiteId = m[1];
    const sub = (m[2] || '').replace(/\/+$/, '');
    let child: React.ReactNode = null;
    let sm: RegExpMatchArray | null;
    if (sub === '') child = <WebsitePage websiteId={websiteId} />;
    else if (sub === 'realtime') child = <RealtimePage websiteId={websiteId} />;
    else if (sub === 'events') child = <EventsPage websiteId={websiteId} />;
    else if (sub === 'sessions') child = <SessionsPage websiteId={websiteId} />;
    else if ((sm = sub.match(/^sessions\/([^/]+)$/)))
      child = <SessionProfile websiteId={websiteId} sessionId={sm[1]} />;
    else if (sub === 'replays') child = <ReplaysPage websiteId={websiteId} />;
    else if ((sm = sub.match(/^replays\/([^/]+)$/)))
      child = <ReplayPlayback websiteId={websiteId} replayId={sm[1]} />;
    else if (sub === 'errors') child = <ErrorsPage websiteId={websiteId} />;
    else if ((sm = sub.match(/^errors\/([^/]+)$/)))
      child = <ErrorIssuePage websiteId={websiteId} issueId={sm[1]} />;
    else if (sub === 'compare') child = <ComparePage websiteId={websiteId} />;
    else if (sub === 'segments') child = <SegmentsPage websiteId={websiteId} />;
    else if (sub === 'cohorts') child = <CohortsPage websiteId={websiteId} />;
    else if (sub === 'settings') child = <WebsiteInlineSettingsPage websiteId={websiteId} />;
    else if (sub === 'attribution') child = <AttributionPage websiteId={websiteId} />;
    else if (sub === 'breakdown') child = <BreakdownPage websiteId={websiteId} />;
    else if (sub === 'funnels') child = <FunnelsPage websiteId={websiteId} />;
    else if (sub === 'goals') child = <GoalsPage websiteId={websiteId} />;
    else if (sub === 'heatmaps') child = <HeatmapsPage websiteId={websiteId} />;
    else if (sub === 'journeys') child = <JourneysPage websiteId={websiteId} />;
    else if (sub === 'performance') child = <PerformancePage websiteId={websiteId} />;
    else if (sub === 'retention') child = <RetentionPage websiteId={websiteId} />;
    else if (sub === 'revenue') child = <RevenuePage websiteId={websiteId} />;
    else if (sub === 'utm') child = <UTMPage websiteId={websiteId} />;
    else child = <WebsitePage websiteId={websiteId} />;

    return <WebsiteLayout websiteId={websiteId}>{child}</WebsiteLayout>;
  }

  // Links
  if (innerPath === '/links') return <LinksPage />;
  if ((m = innerPath.match(/^\/links\/([^/]+)\/edit$/))) return <LinkEditPage linkId={m[1]} />;
  if ((m = innerPath.match(/^\/links\/([^/]+)$/))) return <LinkPage linkId={m[1]} />;

  // Pixels
  if (innerPath === '/pixels') return <PixelsPage />;
  if ((m = innerPath.match(/^\/pixels\/([^/]+)\/edit$/))) return <PixelEditPage pixelId={m[1]} />;
  if ((m = innerPath.match(/^\/pixels\/([^/]+)$/))) return <PixelPage pixelId={m[1]} />;

  // Boards
  if (innerPath === '/boards') return <BoardsPage />;
  if (innerPath === '/boards/create') return <Redirect to="/boards" />;
  if ((m = innerPath.match(/^\/boards\/([^/]+)\/design$/)))
    return <BoardDesignPage boardId={m[1]} />;
  if ((m = innerPath.match(/^\/boards\/([^/]+)\/edit$/))) return <BoardEditPage boardId={m[1]} />;
  if ((m = innerPath.match(/^\/boards\/([^/]+)$/))) return <BoardViewPage boardId={m[1]} />;

  // Settings
  if (innerPath === '/settings') return <Redirect to="/settings/preferences" />;
  if (innerPath.startsWith('/settings/')) {
    let sc: React.ReactNode = <PreferencesPage />;
    if (innerPath === '/settings/preferences') sc = <PreferencesPage />;
    else if (innerPath === '/settings/profile') sc = <ProfilePage />;
    else if (innerPath === '/settings/security') sc = <UserSecurityPage />;
    else if (innerPath === '/settings/api-keys') sc = <ApiKeysPage />;
    else if (innerPath === '/settings/teams') sc = <TeamsSettingsPage />;
    else if ((m = innerPath.match(/^\/settings\/teams\/([^/]+)$/)))
      sc = <TeamSettingsPage teamId={m[1]} />;
    else if ((m = innerPath.match(/^\/settings\/websites\/([^/]+)$/)))
      sc = <WebsiteSettingsPage websiteId={m[1]} />;
    return <SettingsLayout>{sc}</SettingsLayout>;
  }

  // Admin
  if (innerPath === '/admin') return <Redirect to="/admin/users" />;
  if (innerPath.startsWith('/admin/')) {
    let ac: React.ReactNode = <AdminUsersPage />;
    if (innerPath === '/admin/users') ac = <AdminUsersPage />;
    else if ((m = innerPath.match(/^\/admin\/users\/([^/]+)$/)))
      ac = <AdminUserPage userId={m[1]} />;
    else if (innerPath === '/admin/teams') ac = <AdminTeamsPage />;
    else if ((m = innerPath.match(/^\/admin\/teams\/([^/]+)$/)))
      ac = <AdminTeamPage teamId={m[1]} />;
    else if (innerPath === '/admin/websites') ac = <AdminWebsitesPage />;
    else if ((m = innerPath.match(/^\/admin\/websites\/([^/]+)$/)))
      ac = <WebsiteSettingsPage websiteId={m[1]} />;
    else if (innerPath === '/admin/security') ac = <AdminSecurityPage />;
    return <AdminLayout>{ac}</AdminLayout>;
  }

  return <Redirect to="/websites" />;
}

export function AppRouter() {
  const pathname = usePathname().replace(/\/+$/, '') || '/';

  if (pathname === '/') return <RootPage />;
  if (pathname === '/login') return <LoginPage />;
  if (pathname === '/login/two-factor') {
    return (
      <LoginPageWrapper>
        <LoginTwoFactorPage />
      </LoginPageWrapper>
    );
  }
  if (pathname === '/logout') return <LogoutPage />;
  if (pathname === '/sso') return <SSOPage />;

  const shareMatch = pathname.match(/^\/share\/([^/]+)(?:\/.*)?$/);
  if (shareMatch) {
    return (
      <ShareProvider slug={shareMatch[1]}>
        <SharePage />
      </ShareProvider>
    );
  }

  // Mirror next.config.ts team redirects & rewrites while preserving browser pathname for useNavigation()
  if (/^\/teams\/[^/]+\/dashboard\/edit$/.test(pathname)) return <Redirect to="/dashboard/edit" />;
  if (/^\/teams\/[^/]+\/dashboard$/.test(pathname)) return <Redirect to="/dashboard" />;
  const teamBare = pathname.match(/^\/teams\/([^/]+)$/);
  if (teamBare) return <Redirect to={`/teams/${teamBare[1]}/websites`} />;
  const teamSettingsBare = pathname.match(/^\/teams\/([^/]+)\/settings$/);
  if (teamSettingsBare) return <Redirect to={`/teams/${teamSettingsBare[1]}/settings/preferences`} />;

  const teamRewrite = pathname.match(/^\/teams\/[^/]+(\/.*)$/);
  const innerPath = teamRewrite ? teamRewrite[1] : pathname;

  return (
    <App>
      <Suspense fallback={<Loading placement="absolute" />}>{matchMainRoute(innerPath)}</Suspense>
    </App>
  );
}
