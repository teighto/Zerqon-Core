package io.github.teighto.zerqon.paper;

import java.nio.file.Path;
import java.util.List;
import org.apache.maven.repository.internal.MavenRepositorySystemUtils;
import org.eclipse.aether.RepositorySystem;
import org.eclipse.aether.artifact.DefaultArtifact;
import org.eclipse.aether.collection.CollectRequest;
import org.eclipse.aether.connector.basic.BasicRepositoryConnectorFactory;
import org.eclipse.aether.graph.Dependency;
import org.eclipse.aether.repository.LocalRepository;
import org.eclipse.aether.repository.RemoteRepository;
import org.eclipse.aether.repository.RepositoryPolicy;
import org.eclipse.aether.resolution.DependencyRequest;
import org.eclipse.aether.resolution.DependencyResolutionException;
import org.eclipse.aether.spi.connector.RepositoryConnectorFactory;
import org.eclipse.aether.spi.connector.transport.TransporterFactory;
import org.eclipse.aether.transport.http.HttpTransporterFactory;

/** The "libraries" of plugin.yml: Maven Central artifacts, kept in the server's libraries folder. */
final class Libraries {
    private Libraries() {}

    @SuppressWarnings("deprecation")
    static List<Path> fetch(List<String> wanted, Path folder) {
        if (wanted == null || wanted.isEmpty()) return List.of();
        var locator = MavenRepositorySystemUtils.newServiceLocator();
        locator.addService(RepositoryConnectorFactory.class, BasicRepositoryConnectorFactory.class);
        locator.addService(TransporterFactory.class, HttpTransporterFactory.class);
        RepositorySystem system = locator.getService(RepositorySystem.class);
        var session = MavenRepositorySystemUtils.newSession();
        session.setChecksumPolicy(RepositoryPolicy.CHECKSUM_POLICY_FAIL);
        session.setLocalRepositoryManager(system.newLocalRepositoryManager(session, new LocalRepository(folder.toFile())));
        session.setReadOnly();
        var repositories = system.newResolutionRepositories(session, List.of(new RemoteRepository.Builder("central", "default", "https://repo.maven.apache.org/maven2").build()));
        List<Dependency> dependencies = wanted.stream().map(name -> new Dependency(new DefaultArtifact(name), null)).toList();
        try {
            return system.resolveDependencies(session, new DependencyRequest(new CollectRequest((Dependency) null, dependencies, repositories), null))
                    .getArtifactResults().stream().map(result -> result.getArtifact().getFile().toPath()).toList();
        } catch (DependencyResolutionException failure) { throw new IllegalStateException("Cannot download plugin libraries: " + failure.getMessage(), failure); }
    }
}
